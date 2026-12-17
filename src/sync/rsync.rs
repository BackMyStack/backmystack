//! rsync backend: plain-file delta sync over local paths or SSH.
//!
//! Falls back to an internal recursive copy for local targets when the `rsync`
//! binary is unavailable.

use super::{
    copy_tree, list_local_snapshots, local_path, local_snapshot_root, run_tool, tool_exists,
    tree_stats, PullRequest, SnapshotRef, SyncBackend, SyncReport, SyncRequest,
};
use crate::config::TargetConfig;
use crate::error::{BmsError, Result};
use crate::state::LogSink;
use async_trait::async_trait;
use std::path::PathBuf;
use std::time::Instant;

pub struct RsyncBackend;

#[async_trait]
impl SyncBackend for RsyncBackend {
    fn kind(&self) -> &'static str {
        "rsync"
    }

    async fn push(&self, req: &SyncRequest, log: &LogSink) -> Result<SyncReport> {
        let started = Instant::now();
        let src = req.stage_dir.to_string_lossy().to_string();

        if let Some(dest) = local_snapshot_root(&req.target, &req.host_id, &req.snapshot_id) {
            std::fs::create_dir_all(dest.parent().unwrap_or(&dest))?;
            if tool_exists("rsync") {
                let args = vec![
                    "-a".to_string(),
                    "--delete".to_string(),
                    format!("{}/", src.trim_end_matches('/')),
                    format!("{}/", dest.to_string_lossy().trim_end_matches('/')),
                ];
                let (status, _stdout, stderr, _) = run_tool("rsync", &args, &[], log).await?;
                if !status.success() {
                    return Err(BmsError::SyncFailed(format!("rsync push failed: {stderr}")));
                }
            } else {
                log.warn("rsync binary not found; falling back to internal local copy");
                copy_tree(&req.stage_dir, &dest)?;
            }
            let (files, bytes) = tree_stats(&dest);
            return Ok(SyncReport {
                backend: self.kind().into(),
                snapshot_id: req.snapshot_id.clone(),
                location: dest.to_string_lossy().to_string(),
                root: dest,
                files,
                bytes,
                duration_ms: started.elapsed().as_millis() as u64,
            });
        }

        // Remote rsync target: user@host:/path
        let base = req.target.path.trim_end_matches('/').to_string();
        let dest = format!("{base}/{}/{}", req.host_id, req.snapshot_id);
        let args = vec![
            "-a".to_string(),
            "--mkpath".to_string(),
            format!("{}/", src.trim_end_matches('/')),
            format!("{dest}/"),
        ];
        let (status, _stdout, stderr, _) = run_tool("rsync", &args, &[], log).await?;
        if !status.success() {
            return Err(BmsError::SyncFailed(format!("rsync push failed: {stderr}")));
        }
        let (files, bytes) = tree_stats(&req.stage_dir);
        Ok(SyncReport {
            backend: self.kind().into(),
            snapshot_id: req.snapshot_id.clone(),
            location: dest,
            root: req.stage_dir.clone(),
            files,
            bytes,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn pull(&self, req: &PullRequest, log: &LogSink) -> Result<SyncReport> {
        let started = Instant::now();
        std::fs::create_dir_all(&req.dest_dir)?;
        let dest = req.dest_dir.to_string_lossy().to_string();

        if let Some(_local_root) = local_path(&req.target) {
            let src = PathBuf::from(&req.snapshot.location);
            if tool_exists("rsync") {
                let args = vec![
                    "-a".to_string(),
                    "--delete".to_string(),
                    format!("{}/", src.to_string_lossy().trim_end_matches('/')),
                    format!("{}/", dest.trim_end_matches('/')),
                ];
                let (status, _stdout, stderr, _) = run_tool("rsync", &args, &[], log).await?;
                if !status.success() {
                    return Err(BmsError::SyncFailed(format!("rsync pull failed: {stderr}")));
                }
            } else {
                log.warn("rsync binary not found; falling back to internal local copy");
                copy_tree(&src, &req.dest_dir)?;
            }
        } else {
            let src = format!("{}/", req.snapshot.location.trim_end_matches('/'));
            let args = vec![
                "-a".to_string(),
                src,
                format!("{}/", dest.trim_end_matches('/')),
            ];
            let (status, _stdout, stderr, _) = run_tool("rsync", &args, &[], log).await?;
            if !status.success() {
                return Err(BmsError::SyncFailed(format!("rsync pull failed: {stderr}")));
            }
        }
        let (files, bytes) = tree_stats(&req.dest_dir);
        Ok(SyncReport {
            backend: self.kind().into(),
            snapshot_id: req.snapshot.id.clone(),
            location: req.dest_dir.to_string_lossy().to_string(),
            root: req.dest_dir.clone(),
            files,
            bytes,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn list_snapshots(&self, target: &TargetConfig) -> Result<Vec<SnapshotRef>> {
        list_local_snapshots(target, self.kind())
    }
}
