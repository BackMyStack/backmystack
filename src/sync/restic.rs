//! restic backend: encrypted, deduplicated snapshots.
//!
//! Remote targets use restic's built-in rclone transport
//! (`restic -r rclone:remote:path`), so rclone is not a separate target kind.
//! The repository is initialized automatically when it does not exist yet, and
//! an optional retention policy runs `restic forget --prune` after each push.

use super::{run_tool, tree_stats, PullRequest, SnapshotRef, SyncBackend, SyncReport, SyncRequest};
use crate::config::{RetentionConfig, TargetConfig};
use crate::error::{BmsError, Result};
use crate::state::LogSink;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Instant;

pub struct ResticBackend;

/// Resolve restic environment, failing early with a helpful message when no
/// password source is configured.
pub fn restic_env(target: &TargetConfig) -> Result<Vec<(String, String)>> {
    let password_env = target
        .options
        .get("password_env")
        .cloned()
        .unwrap_or_else(|| "RESTIC_PASSWORD".to_string());
    // Explicit target env (cloud credentials, per-target overrides).
    let mut env: Vec<(String, String)> = target
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let has_env = |env: &[(String, String)], key: &str| -> bool {
        env.iter().any(|(k, v)| k == key && !v.is_empty())
    };
    let process_has = std::env::var(&password_env)
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let target_env_has = has_env(&env, &password_env);
    let opts_password = target
        .options
        .get("password")
        .map(|p| !p.is_empty())
        .unwrap_or(false);
    let opts_file = target
        .options
        .get("password_file")
        .map(|f| !f.is_empty())
        .unwrap_or(false);

    if !process_has && !target_env_has && !opts_password && !opts_file {
        return Err(BmsError::SyncFailed(format!(
            "restic password not configured: set the {password_env} environment variable for the bms service, \
             add it to the target env, or add options.password_file (recommended) / options.password"
        )));
    }
    if !process_has && !target_env_has {
        if let Some(pw) = target.options.get("password") {
            env.push((password_env.clone(), pw.clone()));
        } else if let Some(file) = target.options.get("password_file") {
            let raw = std::fs::read_to_string(file).map_err(|e| {
                BmsError::SyncFailed(format!("cannot read restic password_file '{file}': {e}"))
            })?;
            env.push((password_env.clone(), raw.trim().to_string()));
        }
    }
    if let Some(cache) = target.options.get("cache_dir") {
        if !has_env(&env, "RESTIC_CACHE_DIR") {
            env.push(("RESTIC_CACHE_DIR".to_string(), cache.clone()));
        }
    }
    if let Some(compression) = target.options.get("compression") {
        let value = compression.trim();
        if !value.is_empty() && value != "default" && !has_env(&env, "RESTIC_COMPRESSION") {
            env.push(("RESTIC_COMPRESSION".to_string(), value.to_string()));
        }
    }
    Ok(env)
}

/// Non-fatal configuration warnings for a restic target, surfaced in the UI so
/// missing passwords (env var not populated, missing password file) are caught
/// before a backup/snapshot listing fails.
pub fn target_warnings(target: &TargetConfig) -> Vec<String> {
    let mut warnings = Vec::new();
    if target.kind != "restic" {
        return warnings;
    }
    let password_env = target
        .options
        .get("password_env")
        .cloned()
        .unwrap_or_else(|| "RESTIC_PASSWORD".to_string());
    let env_set = std::env::var(&password_env)
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let target_env_set = target
        .env
        .get(&password_env)
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let has_password = target
        .options
        .get("password")
        .map(|p| !p.is_empty())
        .unwrap_or(false);
    let password_file = target
        .options
        .get("password_file")
        .filter(|f| !f.trim().is_empty());

    if !env_set && !target_env_set && !has_password && password_file.is_none() {
        warnings.push(format!(
            "Restic password not configured: the bms service has no {password_env} environment variable. Set a Password file on this target, add {password_env}=... under Env vars, or export {password_env} for the service. Backups and snapshot listing will fail until then."
        ));
    } else if let Some(file) = password_file {
        let path = crate::config::expand_tilde(file);
        match std::fs::read_to_string(&path) {
            Ok(content) if !content.trim().is_empty() => {}
            Ok(_) => warnings.push(format!("Password file '{file}' is empty.")),
            Err(e) => warnings.push(format!("Password file '{file}' is not readable: {e}")),
        }
    }
    warnings
}

/// Create the repository when it does not exist yet (`restic init`).
async fn ensure_repo(
    target: &TargetConfig,
    env: &[(String, String)],
    log: &LogSink,
) -> Result<()> {
    let probe = vec![
        "-r".to_string(),
        target.path.clone(),
        "cat".to_string(),
        "config".to_string(),
    ];
    let (status, _stdout, _stderr, _) = run_tool("restic", &probe, env, log).await?;
    if status.success() {
        return Ok(());
    }
    log.event(
        "info",
        "sync",
        format!("restic repository not found at {}; initializing", target.path),
    );
    let init = vec!["-r".to_string(), target.path.clone(), "init".to_string()];
    let (status, _stdout, stderr, _) = run_tool("restic", &init, env, log).await?;
    if !status.success() {
        return Err(BmsError::SyncFailed(format!(
            "restic init failed for {}: {stderr}",
            target.path
        )));
    }
    Ok(())
}

/// Build `restic forget` arguments for a retention policy (pure, unit-tested).
pub fn retention_args(repo: &str, host_id: &str, r: &RetentionConfig) -> Vec<String> {
    let mut args = vec![
        "-r".to_string(),
        repo.to_string(),
        "forget".to_string(),
        "--host".to_string(),
        host_id.to_string(),
        // Every run has a unique temp stage path; group only by host so
        // retention applies across runs instead of per path.
        "--group-by".to_string(),
        "host".to_string(),
    ];
    let mut push = |flag: &str, value: Option<u32>| {
        if let Some(n) = value {
            args.push(flag.to_string());
            args.push(n.to_string());
        }
    };
    push("--keep-last", r.keep_last);
    push("--keep-daily", r.keep_daily);
    push("--keep-weekly", r.keep_weekly);
    push("--keep-monthly", r.keep_monthly);
    if r.prune {
        args.push("--prune".to_string());
    }
    args
}

#[derive(Debug, Deserialize)]
struct ResticSnapshot {
    #[serde(default)]
    id: String,
    #[serde(default)]
    short_id: String,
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
        let env = restic_env(&req.target)?;
        ensure_repo(&req.target, &env, log).await?;

        let mut args = vec![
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
        ];
        for app in &req.apps {
            args.push("--tag".to_string());
            args.push(format!("bms_app={app}"));
        }
        if req.has_config {
            args.push("--tag".to_string());
            args.push("bms_has_config=true".to_string());
        }
        args.push("--json".to_string());

        let (status, stdout, stderr, _) = run_tool("restic", &args, &env, log).await?;
        if !status.success() {
            return Err(BmsError::SyncFailed(format!("restic backup failed: {stderr}")));
        }
        let mut snapshot_id = req.snapshot_id.clone();
        for line in stdout.lines().rev() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                if let Some(id) = v.get("snapshot_id").and_then(|s| s.as_str()) {
                    snapshot_id = id.to_string();
                    break;
                }
            }
        }
        let (files, bytes) = tree_stats(&req.stage_dir);

        // Optional retention (`restic forget --prune`), never fails the backup.
        if req.target.retention.is_configured() {
            let args = retention_args(&req.target.path, &req.host_id, &req.target.retention);
            match run_tool("restic", &args, &env, log).await {
                Ok((status, _out, _stderr, _)) if status.success() => {
                    log.event("info", "sync", "restic retention applied (forget --prune)");
                }
                Ok((_status, _out, stderr, _)) => {
                    log.warn(format!(
                        "restic retention failed (snapshot preserved): {stderr}"
                    ));
                }
                Err(e) => {
                    log.warn(format!(
                        "restic retention could not run (snapshot preserved): {e}"
                    ));
                }
            }
        }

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
        let env = restic_env(&req.target)?;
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
        let env = restic_env(target)?;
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
            let apps: Vec<String> = s
                .tags
                .iter()
                .filter_map(|t| t.strip_prefix("bms_app=").map(|v| v.to_string()))
                .collect();
            let timestamp: Option<DateTime<Utc>> = DateTime::parse_from_rfc3339(&s.time)
                .ok()
                .map(|d| d.with_timezone(&Utc));
            let id = if !s.id.is_empty() {
                s.id
            } else if !s.short_id.is_empty() {
                s.short_id
            } else {
                s.hostname.clone()
            };
            let has_config = s.tags.iter().any(|t| t == "bms_has_config=true");
            snaps.push(SnapshotRef {
                id,
                run_id: tag("bms_run_id="),
                host_id: tag("bms_host_id=").or_else(|| {
                    if s.hostname.is_empty() {
                        None
                    } else {
                        Some(s.hostname.clone())
                    }
                }),
                timestamp,
                apps,
                has_config,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn retention_args_include_policy_and_prune() {
        let r = RetentionConfig {
            keep_last: Some(3),
            keep_daily: Some(7),
            keep_weekly: Some(4),
            keep_monthly: None,
            prune: true,
        };
        let args = retention_args("rclone:remote:bms", "nas", &r);
        assert_eq!(args[0..4], ["-r", "rclone:remote:bms", "forget", "--host"]);
        assert!(args.windows(2).any(|w| w[0] == "--group-by" && w[1] == "host"));
        assert!(args.contains(&"--keep-last".to_string()));
        assert!(args.contains(&"7".to_string()));
        assert!(args.contains(&"--prune".to_string()));
        assert!(!args.contains(&"--keep-monthly".to_string()));
    }

    #[test]
    fn target_warnings_flag_unset_password_and_missing_file() {
        let env_var = "BMS_TEST_NO_SUCH_PW_ENV";
        let target = TargetConfig {
            path: "/tmp/repo".into(),
            options: BTreeMap::from([("password_env".to_string(), env_var.to_string())]),
            ..Default::default()
        };
        let warnings = target_warnings(&target);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains(env_var));

        // Populated via target env -> no warning.
        let mut populated = target.clone();
        populated.env.insert(env_var.to_string(), "secret".to_string());
        assert!(target_warnings(&populated).is_empty());

        // Missing / empty / valid password files.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.pw");
        let mut with_missing_file = target.clone();
        with_missing_file.options.insert("password_file".into(), missing.to_string_lossy().to_string());
        assert!(target_warnings(&with_missing_file)[0].contains("not readable"));

        let empty = dir.path().join("empty.pw");
        std::fs::write(&empty, "  \n").unwrap();
        let mut with_empty_file = target.clone();
        with_empty_file.options.insert("password_file".into(), empty.to_string_lossy().to_string());
        assert!(target_warnings(&with_empty_file)[0].contains("empty"));

        let good = dir.path().join("good.pw");
        std::fs::write(&good, "secret\n").unwrap();
        let mut with_good_file = target.clone();
        with_good_file.options.insert("password_file".into(), good.to_string_lossy().to_string());
        assert!(target_warnings(&with_good_file).is_empty());
    }

    #[test]
    fn missing_password_is_reported_clearly() {
        let target = TargetConfig {
            path: "/tmp/repo".into(),
            options: BTreeMap::from([("password_env".to_string(), "BMS_TEST_NO_SUCH_ENV".to_string())]),
            ..Default::default()
        };
        let err = restic_env(&target).unwrap_err();
        assert!(err.to_string().contains("password not configured"));
        assert!(err.to_string().contains("BMS_TEST_NO_SUCH_ENV"));
    }

    #[test]
    fn target_env_and_compression_are_passed_to_restic() {
        let target = TargetConfig {
            path: "s3:https://s3.amazonaws.com/bucket/bms".into(),
            options: BTreeMap::from([("compression".to_string(), "max".to_string())]),
            env: BTreeMap::from([
                ("RESTIC_PASSWORD".to_string(), "pw".to_string()),
                ("AWS_ACCESS_KEY_ID".to_string(), "key".to_string()),
            ]),
            ..Default::default()
        };
        let env = restic_env(&target).unwrap();
        assert!(env.contains(&("AWS_ACCESS_KEY_ID".to_string(), "key".to_string())));
        assert!(env.contains(&("RESTIC_PASSWORD".to_string(), "pw".to_string())));
        assert!(env.contains(&("RESTIC_COMPRESSION".to_string(), "max".to_string())));
    }

    #[test]
    fn password_file_is_read_into_env() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pw");
        std::fs::write(&file, "s3cret\n").unwrap();
        let target = TargetConfig {
            path: "/tmp/repo".into(),
            options: BTreeMap::from([
                ("password_env".to_string(), "BMS_TEST_NO_SUCH_ENV".to_string()),
                ("password_file".to_string(), file.to_string_lossy().to_string()),
            ]),
            ..Default::default()
        };
        let env = restic_env(&target).unwrap();
        assert!(env.contains(&("BMS_TEST_NO_SUCH_ENV".to_string(), "s3cret".to_string())));
    }
}
