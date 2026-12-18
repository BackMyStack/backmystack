//! Configuration bundle backup/restore pipeline.
//!
//! Every backup snapshot carries `bms-config/` (config.yaml + user plugins).
//! Settings can list config-bearing snapshots and restore them; a fresh install
//! supplies a target repository first, which is preserved as the default target.

use super::{verify, Engine};
use crate::config::{Config, TargetConfig};
use crate::configbundle;
use crate::error::{BmsError, Result};
use crate::state::LogSink;
use crate::sync::{PullRequest, SnapshotRef, SyncRequest};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

fn default_kind() -> String {
    "restic".to_string()
}

/// Target details entered during a fresh-install config restore.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptTarget {
    pub name: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    pub path: String,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl PromptTarget {
    fn to_target_config(&self) -> Result<TargetConfig> {
        if self.name.trim().is_empty()
            || !self
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(BmsError::Config(
                "target name must contain only letters, digits, '-', '_' or '.'".into(),
            ));
        }
        if self.path.trim().is_empty() {
            return Err(BmsError::Config("target repository path is required".into()));
        }
        Ok(TargetConfig {
            kind: if self.kind.trim().is_empty() {
                default_kind()
            } else {
                self.kind.clone()
            },
            path: self.path.trim().to_string(),
            options: self.options.clone(),
            env: self.env.clone(),
            retention: Default::default(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigRestoreRequest {
    /// Target entered by the user (required when no target is configured yet).
    #[serde(default)]
    pub target: Option<PromptTarget>,
    pub snapshot: String,
    /// Confirmation for overwriting an existing configuration.
    #[serde(default)]
    pub yes: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSnapshotsOutcome {
    pub target: String,
    pub target_kind: String,
    pub prompted_target: bool,
    pub existing_config: bool,
    pub snapshots: Vec<SnapshotRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigRestoreOutcome {
    pub snapshot_id: String,
    pub target: String,
    /// Set when a prompted target was preserved as default after restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompted_target_kept: Option<String>,
    pub config_yaml_restored: bool,
    pub plugins_restored: Vec<String>,
    /// Snapshot id of the automatic pre-restore config backup (existing installs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_restore_config_snapshot: Option<String>,
    pub verified_files: usize,
}

impl Engine {
    fn resolve_config_target(
        &self,
        prompted: Option<&PromptTarget>,
    ) -> Result<(String, TargetConfig, bool)> {
        match prompted {
            Some(pt) => {
                let target = pt.to_target_config()?;
                Ok((pt.name.clone(), target, true))
            }
            None => {
                let config = self.config();
                let (name, target) = config.resolve_target(None)?;
                Ok((name, target, false))
            }
        }
    }

    /// List snapshots on a target that carry a configuration bundle.
    pub async fn list_config_snapshots(
        &self,
        prompted: Option<&PromptTarget>,
    ) -> Result<ConfigSnapshotsOutcome> {
        let (target_name, target, is_prompted) = self.resolve_config_target(prompted)?;
        let backend = self.backend(&target)?;
        let snaps = backend.list_snapshots(&target).await?;
        let snapshots: Vec<SnapshotRef> = snaps.into_iter().filter(|s| s.has_config).collect();
        Ok(ConfigSnapshotsOutcome {
            target: target_name,
            target_kind: target.kind.clone(),
            prompted_target: is_prompted,
            existing_config: configbundle::existing_user_config(),
            snapshots,
        })
    }

    /// Push a config-only snapshot of the current configuration to `target`
    /// (used before overwriting an existing config on restore).
    async fn push_config_snapshot(
        &self,
        target: &TargetConfig,
        config: &Config,
        log: &LogSink,
    ) -> Result<String> {
        let ts = Utc::now();
        let run_id = self.state.new_run_id();
        let snapshot_id = crate::sync::snapshot_dir_name(ts, &run_id);
        let stage_parent = self.state.tmp_dir().join(format!("config-backup-{run_id}"));
        let snapshot_dir = stage_parent.join(&snapshot_id);
        std::fs::create_dir_all(&snapshot_dir)?;

        let bundle = configbundle::write_bundle(&snapshot_dir, config)?;
        let mut manifest = verify::Manifest::new(&run_id, &self.host_id, ts, Vec::new());
        manifest.config = Some(bundle);
        manifest.write_to(&snapshot_dir)?;
        verify::generate_checksums(&snapshot_dir)?;

        let backend = self.backend(target)?;
        let req = SyncRequest {
            run_id: run_id.clone(),
            host_id: self.host_id.clone(),
            snapshot_id: snapshot_id.clone(),
            timestamp: ts,
            target: target.clone(),
            stage_dir: snapshot_dir,
            apps: Vec::new(),
            has_config: true,
        };
        let result = backend.push(&req, log).await;
        let _ = std::fs::remove_dir_all(&stage_parent);
        let report = result?;
        log.event(
            "info",
            "config",
            format!("backed up current configuration as snapshot {}", report.snapshot_id),
        );
        Ok(report.snapshot_id)
    }

    /// Restore `config.yaml` + user plugins from a snapshot.
    pub async fn restore_config(
        &self,
        req: &ConfigRestoreRequest,
        log: &LogSink,
        token: &CancellationToken,
    ) -> Result<ConfigRestoreOutcome> {
        if token.is_cancelled() {
            return Err(BmsError::Aborted("cancelled by user".into()));
        }
        let config = self.config();
        let (target_name, target, is_prompted) =
            self.resolve_config_target(req.target.as_ref())?;
        let backend = self.backend(&target)?;
        let snaps = backend.list_snapshots(&target).await?;
        let config_snaps: Vec<SnapshotRef> = snaps.into_iter().filter(|s| s.has_config).collect();
        if config_snaps.is_empty() {
            return Err(BmsError::SyncFailed(format!(
                "no configuration snapshots found on target '{}'",
                target.path
            )));
        }
        let snapshot = if req.snapshot.trim().is_empty() || req.snapshot == "latest" {
            config_snaps[0].clone()
        } else {
            config_snaps
                .iter()
                .find(|s| {
                    s.id == req.snapshot
                        || s.id.starts_with(&req.snapshot)
                        || s.run_id.as_deref() == Some(req.snapshot.as_str())
                })
                .cloned()
                .ok_or_else(|| {
                    BmsError::SyncFailed(format!(
                        "configuration snapshot '{}' not found on target",
                        req.snapshot
                    ))
                })?
        };

        let existing = configbundle::existing_user_config();
        if existing && !req.yes {
            return Err(BmsError::Aborted(
                "restoring configuration overwrites the existing config: confirm (yes) to continue".into(),
            ));
        }
        if token.is_cancelled() {
            return Err(BmsError::Aborted("cancelled by user".into()));
        }

        // Existing install: back up the current configuration first.
        let pre_restore = if existing {
            Some(self.push_config_snapshot(&target, &config, log).await?)
        } else {
            None
        };

        let staging = self
            .state
            .tmp_dir()
            .join(format!("config-restore-{}", self.state.new_run_id()));
        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        std::fs::create_dir_all(&staging)?;

        let pull = PullRequest {
            target: target.clone(),
            snapshot: snapshot.clone(),
            dest_dir: staging.clone(),
        };
        let report = match backend.pull(&pull, log).await {
            Ok(r) => r,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        };
        let root = report.root;
        let verified = match verify::verify_checksums(&root) {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        };
        log.event(
            "info",
            "verify",
            format!("verified {verified} file(s) before restoring configuration"),
        );
        let (mut restored_cfg, restored_bundle) = match configbundle::restore_bundle(&root) {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        };
        let _ = std::fs::remove_dir_all(&staging);

        // Fresh-install restore: keep the prompted target and make it default.
        let prompted_kept = if is_prompted {
            restored_cfg.targets.insert(target_name.clone(), target.clone());
            restored_cfg.default_target = Some(target_name.clone());
            restored_cfg.validate()?;
            let yaml = restored_cfg.to_yaml()?;
            let path = Config::path();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, &yaml)?;
            log.event(
                "info",
                "config",
                format!("kept prompted target '{target_name}' and set it as default"),
            );
            Some(target_name.clone())
        } else {
            None
        };

        self.replace_config(restored_cfg);
        self.reload_plugins()?;
        log.event(
            "info",
            "config",
            format!(
                "restored configuration from snapshot {} ({} plugin manifest(s))",
                snapshot.id,
                restored_bundle.plugins.len()
            ),
        );
        Ok(ConfigRestoreOutcome {
            snapshot_id: snapshot.id,
            target: target_name,
            prompted_target_kept: prompted_kept,
            config_yaml_restored: restored_bundle.config_yaml,
            plugins_restored: restored_bundle.plugins,
            pre_restore_config_snapshot: pre_restore,
            verified_files: verified,
        })
    }
}
