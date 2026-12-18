//! Sync backends: normalized target layout, snapshot listing and transfer.

pub mod rclone;
pub mod restic;
pub mod rsync;

use crate::config::{expand_tilde, TargetConfig};
use crate::error::{BmsError, Result};
use crate::state::LogSink;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Built-in sync backend registry.
///
/// This is the modular extension point for future storage backends: implement
/// [`SyncBackend`], add it here, and set `targets.<name>.kind` to its `kind()`
/// value. The web UI exposes `restic` only; other kinds remain available in
/// config for compatibility or future backends.
pub fn builtin_backends() -> std::collections::BTreeMap<String, Arc<dyn SyncBackend>> {
    let mut backends: std::collections::BTreeMap<String, Arc<dyn SyncBackend>> =
        std::collections::BTreeMap::new();
    backends.insert("rsync".into(), Arc::new(rsync::RsyncBackend));
    backends.insert("rclone".into(), Arc::new(rclone::RcloneBackend));
    backends.insert("restic".into(), Arc::new(restic::ResticBackend));
    backends
}

/// Snapshot directory name: `<YYYY-MM-DDTHH-MM-SSZ>_<ulid>`.
pub fn snapshot_dir_name(ts: DateTime<Utc>, ulid: &str) -> String {
    format!("{}_{}", ts.format("%Y-%m-%dT%H-%M-%SZ"), ulid)
}

/// Timestamp prefix used by `snapshot_dir_name`.
pub fn parse_snapshot_dir_name(name: &str) -> Option<(DateTime<Utc>, String)> {
    let (ts_part, ulid_part) = name.rsplit_once('_')?;
    let ts = chrono::NaiveDateTime::parse_from_str(ts_part, "%Y-%m-%dT%H-%M-%SZ").ok()?;
    Some((DateTime::<Utc>::from_naive_utc_and_offset(ts, Utc), ulid_part.to_string()))
}

/// If a target path denotes a local directory, return it expanded.
pub fn local_path(target: &TargetConfig) -> Option<PathBuf> {
    let p = target.path.as_str();
    if p.starts_with('/') || p.starts_with('.') || p.starts_with('~') {
        return Some(expand_tilde(p));
    }
    None
}

/// Compute the plain-file snapshot root for local targets.
pub fn local_snapshot_root(target: &TargetConfig, host_id: &str, snapshot_id: &str) -> Option<PathBuf> {
    local_path(target).map(|root| root.join(host_id).join(snapshot_id))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncRequest {
    pub run_id: String,
    pub host_id: String,
    pub snapshot_id: String,
    pub timestamp: DateTime<Utc>,
    pub target: TargetConfig,
    /// Directory containing `manifest.json`, `checksums.sha256` and `apps/`.
    pub stage_dir: PathBuf,
    pub apps: Vec<String>,
    /// Whether the snapshot includes the `bms-config` bundle.
    #[serde(default)]
    pub has_config: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullRequest {
    pub target: TargetConfig,
    pub snapshot: SnapshotRef,
    /// Directory the snapshot tree is materialized into.
    pub dest_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReport {
    pub backend: String,
    pub snapshot_id: String,
    /// Human readable location (local path or remote spec).
    pub location: String,
    /// Materialized root containing `manifest.json` / `apps/` (after push or pull).
    pub root: PathBuf,
    pub files: u64,
    pub bytes: u64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotRef {
    pub id: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub host_id: Option<String>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default)]
    pub apps: Vec<String>,
    /// True when the snapshot contains the bundled bms configuration.
    #[serde(default)]
    pub has_config: bool,
    pub location: String,
    pub backend: String,
}

#[async_trait]
pub trait SyncBackend: Send + Sync {
    fn kind(&self) -> &'static str;
    async fn push(&self, req: &SyncRequest, log: &LogSink) -> Result<SyncReport>;
    async fn pull(&self, req: &PullRequest, log: &LogSink) -> Result<SyncReport>;
    async fn list_snapshots(&self, target: &TargetConfig) -> Result<Vec<SnapshotRef>>;
}

/// List snapshots for a local plain-file target by scanning `manifest.json` files.
pub fn list_local_snapshots(target: &TargetConfig, backend: &str) -> Result<Vec<SnapshotRef>> {
    let Some(root) = local_path(target) else {
        return Err(BmsError::SyncFailed(format!(
            "listing snapshots on remote {backend} target '{}' is not supported; use a local path or restic",
            target.path
        )));
    };
    let mut snaps = Vec::new();
    if !root.is_dir() {
        return Ok(snaps);
    }
    for host_entry in read_dirs(&root) {
        for snap_entry in read_dirs(&host_entry) {
            let manifest_path = snap_entry.join("manifest.json");
            let Some(manifest) = crate::engine::verify::read_manifest(&manifest_path) else {
                continue;
            };
            let id = snap_entry
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            snaps.push(SnapshotRef {
                id,
                run_id: Some(manifest.run_id.clone()),
                host_id: Some(manifest.host_id.clone()),
                timestamp: Some(manifest.timestamp),
                apps: manifest.apps.iter().map(|a| a.app_id.clone()).collect(),
                has_config: manifest.config.is_some(),
                location: snap_entry.to_string_lossy().to_string(),
                backend: backend.to_string(),
            });
        }
    }
    snaps.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    Ok(snaps)
}

fn read_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Recursively copy `src` into `dst`, creating parents. Returns (files, bytes).
pub fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<(u64, u64)> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let meta = std::fs::symlink_metadata(src)?;
    if meta.is_file() {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        bytes += std::fs::copy(src, dst)?;
        files += 1;
        return Ok((files, bytes));
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        let (f, b) = copy_tree(&path, &target)?;
        files += f;
        bytes += b;
    }
    Ok((files, bytes))
}

/// Count files/bytes in a tree (for reports).
pub fn tree_stats(root: &Path) -> (u64, u64) {
    let mut files = 0u64;
    let mut bytes = 0u64;
    if let Ok(walk) = walkdir::WalkDir::new(root).into_iter().collect::<std::result::Result<Vec<_>, _>>() {
        for entry in walk {
            if entry.file_type().is_file() {
                files += 1;
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (files, bytes)
}

/// Run a command, returning (status, stdout, stderr, elapsed_ms).
pub async fn run_tool(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    log: &LogSink,
) -> Result<(std::process::ExitStatus, String, String, u64)> {
    let started = Instant::now();
    log.event("info", "sync", format!("$ {program} {}", args.join(" ")));
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let output = cmd.output().await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            BmsError::SyncFailed(format!("required tool '{program}' not found in PATH"))
        } else {
            BmsError::SyncFailed(format!("failed to run '{program}': {e}"))
        }
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    log.line("sync", &stdout);
    log.line("sync", &stderr);
    let elapsed = started.elapsed().as_millis() as u64;
    Ok((output.status, stdout, stderr, elapsed))
}

/// Whether a binary exists in PATH.
pub fn tool_exists(program: &str) -> bool {
    let Ok(path) = std::env::var("PATH") else { return false };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(program);
        candidate.is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_names_round_trip() {
        let ts = Utc::now();
        let name = snapshot_dir_name(ts, "01ARZ3NDEKTSV4RRFFQ69G5FAV");
        let (parsed_ts, ulid) = parse_snapshot_dir_name(&name).unwrap();
        assert_eq!(parsed_ts.format("%Y-%m-%dT%H-%M-%SZ").to_string(), ts.format("%Y-%m-%dT%H-%M-%SZ").to_string());
        assert_eq!(ulid, "01ARZ3NDEKTSV4RRFFQ69G5FAV");
    }

    #[test]
    fn local_vs_remote_detection() {
        let t = |p: &str| TargetConfig {
            kind: "rsync".into(),
            path: p.into(),
            ..Default::default()
        };
        assert!(local_path(&t("/srv/backups")).is_some());
        assert!(local_path(&t("~/backups")).is_some());
        assert!(local_path(&t("user@host:/srv/backups")).is_none());
        assert!(local_path(&t("remote:bucket/prefix")).is_none());
    }
}
