//! restic backend: encrypted, deduplicated snapshots (pairs with rclone: repos).

use super::{run_tool, tree_stats, PullRequest, SnapshotRef, SyncBackend, SyncReport, SyncRequest};
use crate::config::TargetConfig;
use crate::error::{BmsError, Result};
use crate::state::LogSink;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Instant;

pub struct ResticBackend;

fn restic_env(target: &TargetConfig) -> Vec<(String, String)> {
    let password_env = target
        .options
        .get("password_env")
        .cloned()
        .unwrap_or_else(|| "RESTIC_PASSWORD".to_string());
    let mut env: Vec<(String, String)> = Vec::new();
    if std::env::var(&password_env).is_err() {
        if let Some(pw) = target.options.get("password") {
            env.push((password_env, pw.clone()));
        }
    }
    if let Some(cache) = target.options.get("cache_dir") {
        env.push(("RESTIC_CACHE_DIR".to_string(), cache.clone()));
    }
    env
}

#[derive(Debug, Deserialize)]
struct ResticSnapshot {
    #[serde(default)]
    id: String,
    #[serde(default)]
    time: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    hostname: String,
}

#[async_trait]
impl SyncBackend for ResticBackend {
    fn kind(&self) -> &'static str {
        "restic"
    }

    async fn push(&self, req: &SyncRequest, log: &LogSink) -> Result<SyncReport> {
        let started = Instant::now();
        let env = restic_env(&req.target);
        let args = vec![
            "-r".to_string(),
            req.target.path.clone(),
            "backup".to_string(),
            req.stage_dir.to_string_lossy().to_string(),
            "--host".to_string(),
            req.host_id.clone(),
            "--tag".to_string(),
            format!("bms_run_id={}", req.run_id),
            "--tag".to_string(),
            format!("bms_host_id={}", req.host_id),
            "--tag".to_string(),
            format!("bms_snapshot_id={}", req.snapshot_id),
            "--json".to_string(),
        ];
        let (status, stdout, stderr, _) = run_tool("restic", &args, &env, log).await?;
        if !status.success() {
            return Err(BmsError::SyncFailed(format!("restic backup failed: {stderr}")));
        }
        let mut snapshot_id = req.snapshot_id.clone();
        for line in stdout.lines().rev() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                if v.get("message_type").and_then(|m| m.as_str()) == Some("summary") {
                    // fall through to snapshot lookup below
                }
                if let Some(id) = v.get("snapshot_id").and_then(|s| s.as_str()) {
                    snapshot_id = id.to_string();
                    break;
                }
            }
        }
        let (files, bytes) = tree_stats(&req.stage_dir);
        Ok(SyncReport {
            backend: self.kind().into(),
            snapshot_id,
            location: req.target.path.clone(),
            root: req.stage_dir.clone(),
            files,
            bytes,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn pull(&self, req: &PullRequest, log: &LogSink) -> Result<SyncReport> {
        let started = Instant::now();
        std::fs::create_dir_all(&req.dest_dir)?;
        let env = restic_env(&req.target);
        let args = vec![
            "-r".to_string(),
            req.target.path.clone(),
            "restore".to_string(),
            req.snapshot.id.clone(),
            "--target".to_string(),
            req.dest_dir.to_string_lossy().to_string(),
        ];
        let (status, _stdout, stderr, _) = run_tool("restic", &args, &env, log).await?;
        if !status.success() {
            return Err(BmsError::SyncFailed(format!("restic restore failed: {stderr}")));
        }
        let root = find_snapshot_root(&req.dest_dir).ok_or_else(|| {
            BmsError::SyncFailed(format!(
                "restic restore completed but no manifest.json was found under {}",
                req.dest_dir.display()
            ))
        })?;
        let (files, bytes) = tree_stats(&root);
        Ok(SyncReport {
            backend: self.kind().into(),
            snapshot_id: req.snapshot.id.clone(),
            location: root.to_string_lossy().to_string(),
            root,
            files,
            bytes,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn list_snapshots(&self, target: &TargetConfig) -> Result<Vec<SnapshotRef>> {
        let env = restic_env(target);
        let dummy_store = crate::state::StateStore::new(crate::state::state_dir());
        let log = dummy_store.log_sink("restic-list");
        let args = vec![
            "-r".to_string(),
            target.path.clone(),
            "snapshots".to_string(),
            "--json".to_string(),
        ];
        let (status, stdout, stderr, _) = run_tool("restic", &args, &env, &log).await?;
        if !status.success() {
            return Err(BmsError::SyncFailed(format!("restic snapshots failed: {stderr}")));
        }
        let parsed: Vec<ResticSnapshot> = serde_json::from_str(stdout.trim())
            .map_err(|e| BmsError::SyncFailed(format!("parse restic snapshots: {e}")))?;
        let mut snaps = Vec::new();
        for s in parsed {
            let tag = |prefix: &str| -> Option<String> {
                s.tags
                    .iter()
                    .find_map(|t| t.strip_prefix(prefix).map(|v| v.to_string()))
            };
            let timestamp: Option<DateTime<Utc>> = DateTime::parse_from_rfc3339(&s.time)
                .ok()
                .map(|d| d.with_timezone(&Utc));
            snaps.push(SnapshotRef {
                id: if s.id.is_empty() { s.hostname.clone() } else { s.id },
                run_id: tag("bms_run_id="),
                host_id: tag("bms_host_id="),
                timestamp,
                apps: Vec::new(),
                location: target.path.clone(),
                backend: "restic".into(),
            });
        }
        snaps.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        Ok(snaps)
    }
}

/// Locate the directory containing `manifest.json` inside a restore target.
pub fn find_snapshot_root(dest: &std::path::Path) -> Option<PathBuf> {
    if dest.join("manifest.json").is_file() {
        return Some(dest.to_path_buf());
    }
    for entry in walkdir::WalkDir::new(dest).into_iter().filter_map(|e| e.ok()) {
        if entry.file_type().is_dir() && entry.path().join("manifest.json").is_file() {
            return Some(entry.path().to_path_buf());
        }
    }
    None
}
