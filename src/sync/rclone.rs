//! rclone backend: plain-file sync to cloud/WebDAV targets (local paths use an
//! internal copy so tests and local remotes work without the binary).

use super::{
    copy_tree, list_local_snapshots, local_path, run_tool, tree_stats, PullRequest, SnapshotRef,
    SyncBackend, SyncReport, SyncRequest,
};
use crate::config::TargetConfig;
use crate::error::{BmsError, Result};
use crate::state::LogSink;
use async_trait::async_trait;
use std::time::Instant;

pub struct RcloneBackend;

#[async_trait]
impl SyncBackend for RcloneBackend {
    fn kind(&self) -> &'static str {
        "rclone"
    }

    async fn push(&self, req: &SyncRequest, log: &LogSink) -> Result<SyncReport> {
        let started = Instant::now();
        let src = req.stage_dir.to_string_lossy().to_string();

        if let Some(root) = local_path(&req.target) {
            let dest = root.join(&req.host_id).join(&req.snapshot_id);
            std::fs::create_dir_all(dest.parent().unwrap_or(&dest))?;
            copy_tree(&req.stage_dir, &dest)?;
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

        let dest = format!(
            "{}/{}/{}",
            req.target.path.trim_end_matches('/'),
            req.host_id,
            req.snapshot_id
        );
        let args = vec!["copy".to_string(), src, dest.clone()];
        let (status, _stdout, stderr, _) = run_tool("rclone", &args, &[], log).await?;
        if !status.success() {
            return Err(BmsError::SyncFailed(format!("rclone push failed: {stderr}")));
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

        if local_path(&req.target).is_some() {
            let src = std::path::PathBuf::from(&req.snapshot.location);
            copy_tree(&src, &req.dest_dir)?;
        } else {
            let args = vec![
                "copy".to_string(),
                req.snapshot.location.clone(),
                req.dest_dir.to_string_lossy().to_string(),
            ];
            let (status, _stdout, stderr, _) = run_tool("rclone", &args, &[], log).await?;
            if !status.success() {
                return Err(BmsError::SyncFailed(format!("rclone pull failed: {stderr}")));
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
