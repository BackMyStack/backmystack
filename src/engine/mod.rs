//! Execution pipelines: backup, restore and dry-run planning.

pub mod config_bundle;
pub mod verify;

pub use config_bundle::{
    ConfigRestoreOutcome, ConfigRestoreRequest, ConfigSnapshotsOutcome, PromptTarget,
};

use crate::config::{Config, TargetConfig};
use crate::discovery::{
    discover_all, DiscoveredEntity, Discoverer, PluginMatcher, ResolvedApp, RuntimeKind,
    UnmappedWarning, DockerDiscoverer, HostDiscoverer, ProxmoxDiscoverer,
};
use crate::error::{BmsError, Result};
use crate::hooks::exec::DefaultHookRunner;
use crate::hooks::{HookEnv, HookOutcome, HookRunner};
use crate::discovery::PluginUpgrade;
use crate::plugin::effective::effective_hooks;
use crate::plugin::versioning::PluginVersionStore;
use crate::plugin::{plugin_major, HookSet, PluginManifest, PluginRegistry, RestoreSpec};
use crate::state::{HookOutcomeSummary, LogSink, RunLock, StateStore};
use crate::sync::{
    self, local_snapshot_root, PullRequest, SnapshotRef, SyncBackend, SyncRequest,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio_util::sync::CancellationToken;

pub struct Engine {
    config: RwLock<Config>,
    pub state: StateStore,
    plugins: RwLock<PluginRegistry>,
    pub discoverers: Vec<Box<dyn Discoverer>>,
    pub hooks: Arc<dyn HookRunner>,
    pub backends: BTreeMap<String, Arc<dyn SyncBackend>>,
    host_id: RwLock<String>,
    reload: RwLock<ReloadInfo>,
}

/// Status of the last live config/plugin reload attempt (file watcher / SIGHUP).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReloadInfo {
    #[serde(default)]
    pub last_reload_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_reload_error: Option<String>,
    #[serde(default)]
    pub generation: u64,
}

impl Engine {
    pub fn new(config: Config, state: StateStore) -> Result<Self> {
        let plugin_registry = PluginRegistry::load(&config.plugin_dirs)?;
        let host_id = config.host_id();
        let docker_socket = resolve_docker_socket(&config);
        let hooks: Arc<dyn HookRunner> =
            Arc::new(DefaultHookRunner::new(docker_socket.clone(), config.env.clone()));
        let discoverers: Vec<Box<dyn Discoverer>> = vec![
            Box::new(DockerDiscoverer::docker(docker_socket)),
            Box::new(DockerDiscoverer::podman()),
            Box::new(ProxmoxDiscoverer),
            Box::new(HostDiscoverer),
        ];
        let backends: BTreeMap<String, Arc<dyn SyncBackend>> = sync::builtin_backends();
        Ok(Self {
            config: RwLock::new(config),
            state,
            plugins: RwLock::new(plugin_registry),
            discoverers,
            hooks,
            backends,
            host_id: RwLock::new(host_id),
            reload: RwLock::new(ReloadInfo::default()),
        })
    }

    pub fn host_id(&self) -> String {
        self.host_id
            .read()
            .map(|h| h.clone())
            .unwrap_or_else(|_| "localhost".to_string())
    }

    pub fn reload_info(&self) -> ReloadInfo {
        self.reload
            .read()
            .map(|r| r.clone())
            .unwrap_or_default()
    }

    /// Reload `config.yaml` and plugin manifests from disk. On any validation
    /// error the previous configuration/plugins are kept and the error is
    /// recorded for the UI/logs.
    pub fn reload_from_disk(&self) -> Result<()> {
        match self.try_reload_from_disk() {
            Ok(()) => {
                if let Ok(mut r) = self.reload.write() {
                    r.last_reload_at = Some(Utc::now());
                    r.last_reload_error = None;
                    r.generation = r.generation.wrapping_add(1);
                }
                Ok(())
            }
            Err(e) => {
                if let Ok(mut r) = self.reload.write() {
                    r.last_reload_error = Some(e.to_string());
                }
                Err(e)
            }
        }
    }

    fn try_reload_from_disk(&self) -> Result<()> {
        let config = Config::load()?;
        let plugins = PluginRegistry::load(&config.plugin_dirs)?;
        let host = config.host_id();
        if let Ok(mut guard) = self.config.write() {
            *guard = config;
        }
        if let Ok(mut guard) = self.plugins.write() {
            *guard = plugins;
        }
        if let Ok(mut guard) = self.host_id.write() {
            *guard = host;
        }
        Ok(())
    }

    pub fn config(&self) -> Config {
        self.config.read().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn plugins(&self) -> PluginRegistry {
        self.plugins.read().map(|p| p.clone()).unwrap_or_default()
    }

    /// Hot-reload plugin manifests from disk.
    pub fn reload_plugins(&self) -> Result<()> {
        let dirs = self.config().plugin_dirs;
        let reg = PluginRegistry::load(&dirs)?;
        if let Ok(mut guard) = self.plugins.write() {
            *guard = reg;
        }
        Ok(())
    }

    /// Replace the in-memory config (after a web UI edit).
    pub fn replace_config(&self, cfg: Config) {
        let host = cfg.host_id();
        if let Ok(mut guard) = self.config.write() {
            *guard = cfg;
        }
        if let Ok(mut guard) = self.host_id.write() {
            *guard = host;
        }
        if let Ok(mut r) = self.reload.write() {
            // The applied config is valid; clear any stale watcher error.
            r.last_reload_error = None;
        }
    }

    pub fn backend(&self, target: &TargetConfig) -> Result<Arc<dyn SyncBackend>> {
        self.backends.get(&target.kind).cloned().ok_or_else(|| {
            BmsError::Config(format!("unknown sync backend '{}'", target.kind))
        })
    }

    pub async fn discover(&self) -> Result<DiscoveryResult> {
        let entities = discover_all(&self.discoverers).await?;
        let config = self.config();
        let plugins = self.plugins();
        let (mut apps, unmapped) = PluginMatcher::resolve(&entities, &plugins, &config);

        // Breaking plugin upgrade gate: compare the last successful backup's
        // plugin version (per app) with the current plugin major version.
        let versions = PluginVersionStore::load(&self.state);
        for app in &mut apps {
            let accepted = config
                .apps
                .get(&app.app_id)
                .and_then(|ov| ov.plugin_version.as_deref());
            if let Some(last) = versions.get(&app.app_id) {
                if last.plugin == app.plugin.id
                    && plugin_major(&app.plugin.version) > plugin_major(&last.version)
                {
                    let accepted_ok = accepted
                        .map(|a| plugin_major(a) >= plugin_major(&app.plugin.version))
                        .unwrap_or(false);
                    if !accepted_ok {
                        let note = app
                            .plugin
                            .upgrade_note(&last.version, &app.plugin.version)
                            .unwrap_or_else(|| {
                                format!(
                                    "plugin '{}' crossed a breaking upgrade from v{} to v{}; review paths and hooks before continuing",
                                    app.plugin.id, last.version, app.plugin.version
                                )
                            });
                        app.upgrade = Some(PluginUpgrade {
                            from_version: last.version.clone(),
                            to_version: app.plugin.version.clone(),
                            note,
                        });
                    }
                }
            }
        }
        Ok(DiscoveryResult {
            host_id: self.host_id(),
            entities,
            apps,
            unmapped,
        })
    }

    /// List snapshots for the resolved target.
    pub async fn list_snapshots(&self, target_name: Option<&str>) -> Result<Vec<SnapshotRef>> {
        let config = self.config();
        let (_name, target) = config.resolve_target(target_name)?;
        let backend = self.backend(&target)?;
        backend.list_snapshots(&target).await
    }

    fn resolve_requested<'a>(
        &self,
        requested: &[String],
        apps: &'a [ResolvedApp],
    ) -> Result<Vec<&'a ResolvedApp>> {
        if requested.is_empty() {
            return Ok(apps.iter().collect());
        }
        let mut out = Vec::new();
        for name in requested {
            let found = apps.iter().find(|a| {
                a.app_id == *name
                    || a.entity
                        .as_ref()
                        .map(|e| e.name == *name || e.id == *name)
                        .unwrap_or(false)
            });
            match found {
                Some(app) => out.push(app),
                None => {
                    return Err(BmsError::Discovery(format!(
                        "app '{name}' was not discovered or configured; available: [{}]",
                        apps.iter().map(|a| a.app_id.clone()).collect::<Vec<_>>().join(", ")
                    )))
                }
            }
        }
        Ok(out)
    }

    /// Run the backup pipeline (or return a dry-run plan).
    pub async fn backup(
        &self,
        req: &BackupRequest,
        log: &LogSink,
        token: &CancellationToken,
    ) -> Result<BackupOutcome> {
        let config = self.config();
        let (target_name, target) = config.resolve_target(req.target.as_deref())?;
        let backend = self.backend(&target)?;
        let host_id = self.host_id();
        let discovery = self.discover().await?;
        let selected = self.resolve_requested(&req.apps, &discovery.apps)?;
        if selected.is_empty() {
            return Err(BmsError::Discovery(
                "no apps resolved: configure apps in ~/.config/backmystack/config.yaml or pin containers"
                    .into(),
            ));
        }

        // Targets without their own retention inherit the global default.
        let mut effective_target = target.clone();
        if !effective_target.retention.is_configured() && config.default_retention.is_configured() {
            effective_target.retention = config.default_retention.clone();
            log.info("using global default retention policy for this target");
        }

        let ts = Utc::now();
        let snapshot_id = sync::snapshot_dir_name(ts, &req.run_id);
        let planned_root = local_snapshot_root(&target, &host_id, &snapshot_id)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| {
                format!("{}/{}/{}", target.path.trim_end_matches('/'), host_id, snapshot_id)
            });

        if req.dry_run {
            let plan = DryRunPlan {
                run_id: req.run_id.clone(),
                host_id: host_id.clone(),
                target: target_name.clone(),
                target_kind: target.kind.clone(),
                snapshot_id: snapshot_id.clone(),
                snapshot_path: planned_root,
                apps: selected.iter().map(|a| plan_app(a)).collect(),
                unmapped: discovery.unmapped.clone(),
            };
            log.event("info", "dry_run", format!("dry-run plan for {} app(s)", plan.apps.len()));
            return Ok(BackupOutcome::DryRun(plan));
        }

        // Breaking plugin upgrades must be accepted by the user first.
        for app in &selected {
            if let Some(up) = &app.upgrade {
                if !req.accept_plugin_upgrade {
                    return Err(BmsError::PluginUpgradeRequired {
                        app: app.app_id.clone(),
                        from: up.from_version.clone(),
                        to: up.to_version.clone(),
                        note: up.note.clone(),
                    });
                }
            }
        }

        let _lock = RunLock::acquire(&self.state, &target_name)?;
        check_cancel(token)?;

        let stage_parent = self.state.tmp_dir().join(&req.run_id);
        let snapshot_dir = stage_parent.join(&snapshot_id);
        if stage_parent.exists() {
            let _ = std::fs::remove_dir_all(&stage_parent);
        }
        std::fs::create_dir_all(&snapshot_dir)?;

        let mut hook_outcomes: Vec<HookOutcome> = Vec::new();
        let mut outcome_error: Option<BmsError> = None;

        // Phase pre_backup + data staging.
        for app in &selected {
            check_cancel(token)?;
            let app_root = snapshot_dir.join("apps").join(&app.app_id);
            let data_root = app_root.join("data");
            std::fs::create_dir_all(app_root.join("dumps"))?;
            std::fs::create_dir_all(&data_root)?;

            let env = HookEnv {
                run_id: req.run_id.clone(),
                app_id: app.app_id.clone(),
                phase: "pre_backup".into(),
                stage_dir: app_root.clone(),
                container_id: app.entity.as_ref().map(|e| e.id.clone()),
                dry_run: false,
            };
            for spec in &app.hooks.pre_backup {
                check_cancel(token)?;
                let outcome = self.hooks.run(spec, &env, log).await?;
                let ok = outcome.success;
                let detail = outcome
                    .detail
                    .clone()
                    .unwrap_or_else(|| "pre_backup hook failed".into());
                hook_outcomes.push(outcome);
                if !ok {
                    outcome_error = Some(BmsError::PreHookFailed {
                        app: app.app_id.clone(),
                        detail,
                    });
                    break;
                }
            }
            if outcome_error.is_some() {
                break;
            }

            // Stage include paths (minus excludes) under data/<absolute path>.
            if app.include_paths.is_empty() {
                log.warn(format!(
                    "[{}] no include paths resolved; snapshot contains hooks output only",
                    app.app_id
                ));
            }
            for inc in &app.include_paths {
                if !inc.exists() {
                    log.warn(format!(
                        "[{}] include path {} does not exist; skipping",
                        app.app_id,
                        inc.display()
                    ));
                    continue;
                }
                let rel = inc.strip_prefix(Path::new("/")).unwrap_or(inc);
                let dest = data_root.join(rel);
                log.info(format!(
                    "[{}] staging {} -> {}",
                    app.app_id,
                    inc.display(),
                    dest.display()
                ));
                verify::stage_path_with_excludes(inc, &dest, &app.exclude_paths)?;
            }
        }

        if let Some(err) = outcome_error {
            let _ = std::fs::remove_dir_all(&stage_parent);
            return Err(err);
        }
        check_cancel(token)?;

        // Manifest + checksums (configuration bundle is included in every snapshot).
        let bundle_info = crate::configbundle::write_bundle(&snapshot_dir, &config)?;
        log.event(
            "info",
            "config",
            format!(
                "bundled configuration: config.yaml + {} user plugin manifest(s)",
                bundle_info.plugins.len()
            ),
        );
        let mut manifest = verify::Manifest::new(
            &req.run_id,
            &host_id,
            ts,
            selected
                .iter()
                .map(|a| verify::ManifestApp {
                    app_id: a.app_id.clone(),
                    plugin: a.plugin.id.clone(),
                    plugin_version: Some(a.plugin.version.clone()),
                    entity: a.entity.as_ref().map(|e| e.name.clone()),
                    include_paths: a.include_paths.clone(),
                    exclude_paths: a.exclude_paths.clone(),
                    has_restore_command: a.plugin.restore.is_some(),
                    hooks: hook_descriptions(&a.hooks, a.plugin.restore.as_ref()),
                    restore_hooks: Some(HookSet {
                        pre_restore: a.hooks.pre_restore.clone(),
                        post_restore: a.hooks.post_restore.clone(),
                        ..Default::default()
                    }),
                    restore: a.plugin.restore.clone(),
                })
                .collect(),
        );
        manifest.config = Some(bundle_info);
        manifest.write_to(&snapshot_dir)?;
        let checksum_path = verify::generate_checksums(&snapshot_dir)?;

        // Push to target.
        let apps: Vec<String> = selected.iter().map(|a| a.app_id.clone()).collect();
        let sync_req = SyncRequest {
            run_id: req.run_id.clone(),
            host_id: host_id.clone(),
            snapshot_id: snapshot_id.clone(),
            timestamp: ts,
            target: effective_target,
            stage_dir: snapshot_dir.clone(),
            apps: apps.clone(),
            has_config: true,
        };
        let report = backend.push(&sync_req, log).await?;
        log.event(
            "info",
            "sync",
            format!(
                "snapshot {} pushed to {} ({}, {} files, {} bytes); checksums written to {}",
                snapshot_id,
                report.location,
                report.backend,
                report.files,
                report.bytes,
                checksum_path.display()
            ),
        );

        // Remember which plugin versions produced a successful backup (used for
        // the breaking-upgrade gate on future runs).
        let mut versions = PluginVersionStore::load(&self.state);
        for app in &selected {
            versions.record(&self.state, &app.app_id, &app.plugin.id, &app.plugin.version);
        }

        // Phase post_backup: failure marks run failed but preserves snapshot.
        for app in &selected {
            check_cancel(token)?;
            let app_root = snapshot_dir.join("apps").join(&app.app_id);
            let env = HookEnv {
                run_id: req.run_id.clone(),
                app_id: app.app_id.clone(),
                phase: "post_backup".into(),
                stage_dir: app_root,
                container_id: app.entity.as_ref().map(|e| e.id.clone()),
                dry_run: false,
            };
            for spec in &app.hooks.post_backup {
                let outcome = self.hooks.run(spec, &env, log).await?;
                let ok = outcome.success;
                let detail = outcome
                    .detail
                    .clone()
                    .unwrap_or_else(|| "post_backup hook failed".into());
                hook_outcomes.push(outcome);
                if !ok {
                    outcome_error = Some(BmsError::PostHookFailed {
                        app: app.app_id.clone(),
                        detail,
                    });
                    break;
                }
            }
            if outcome_error.is_some() {
                break;
            }
        }

        let _ = std::fs::remove_dir_all(&stage_parent);

        if let Some(err) = outcome_error {
            return Err(err);
        }
        check_cancel(token)?;

        Ok(BackupOutcome::Completed(BackupReport {
            run_id: req.run_id.clone(),
            snapshot: report,
            snapshot_timestamp: ts,
            apps,
            hook_outcomes: hook_outcomes.iter().map(|o| o.to_summary()).collect(),
            unmapped: discovery.unmapped,
        }))
    }

    /// Run the restore pipeline (or return a dry-run preview).
    pub async fn restore(
        &self,
        req: &RestoreRequest,
        log: &LogSink,
        token: &CancellationToken,
    ) -> Result<RestoreOutcome> {
        let config = self.config();
        let (target_name, target) = config.resolve_target(req.target.as_deref())?;
        let backend = self.backend(&target)?;
        let plugins = self.plugins();

        let snapshots = backend.list_snapshots(&target).await?;
        let snapshot = select_snapshot(&snapshots, req.snapshot.as_deref())?;

        // Dry-run preview can run without pulling when snapshot is local.
        if req.dry_run {
            let plan = self
                .build_restore_plan(&plugins, &target_name, &target, &snapshot, req, log, token)
                .await?;
            log.event("info", "dry_run", format!("restore dry-run for app '{}'", req.app));
            return Ok(RestoreOutcome::DryRun(plan));
        }

        if !req.yes {
            return Err(BmsError::Aborted(
                "restore overwrites host paths: pass --yes (or confirm interactively)".into(),
            ));
        }
        check_cancel(token)?;

        let staging = self.state.tmp_dir().join(format!("restore-{}", req.run_id));
        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        std::fs::create_dir_all(&staging)?;

        let pull = PullRequest { target: target.clone(), snapshot: snapshot.clone(), dest_dir: staging.clone() };
        let report = backend.pull(&pull, log).await?;
        let root = report.root;

        let verified_files = if req.skip_verify {
            log.warn("checksum verification skipped (--skip-verify)");
            0
        } else {
            let n = verify::verify_checksums(&root)?;
            log.event("info", "verify", format!("verified {n} file(s) against checksums.sha256"));
            n
        };

        let app_data = root.join("apps").join(&req.app).join("data");
        if !app_data.is_dir() {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(BmsError::SyncFailed(format!(
                "snapshot '{}' does not contain app '{}'",
                snapshot.id, req.app
            )));
        }

        // Determine the app's plugin (from manifest snapshot or the current registry).
        let manifest = verify::read_manifest(&root.join("manifest.json"));
        let manifest_app = manifest
            .as_ref()
            .and_then(|m| m.apps.iter().find(|a| a.app_id == req.app).cloned());
        let plugin: Option<&PluginManifest> = manifest_app
            .as_ref()
            .and_then(|m| plugins.get(&m.plugin))
            .or_else(|| plugins.get(&req.app));
        let app_override = config.apps.get(&req.app).cloned().unwrap_or_default();
        let use_snapshot_behavior = manifest
            .as_ref()
            .map(|m| m.schema_version >= 2)
            .unwrap_or(false)
            && manifest_app.is_some();
        let effective: Option<HookSet> = if use_snapshot_behavior {
            Some(
                manifest_app
                    .as_ref()
                    .and_then(|m| m.restore_hooks.clone())
                    .unwrap_or_default(),
            )
        } else {
            plugin.map(|p| effective_hooks(p, &app_override))
        };
        let restore_spec: Option<RestoreSpec> = if use_snapshot_behavior {
            manifest_app.as_ref().and_then(|m| m.restore.clone())
        } else {
            plugin.and_then(|p| p.restore.clone())
        };
        if use_snapshot_behavior {
            log.info("using restore hooks/command recorded in the snapshot manifest");
        }
        let container_id = discover_container_id(self, &req.app).await;

        let app_stage = root.join("apps").join(&req.app);
        let env = |phase: &str| HookEnv {
            run_id: req.run_id.clone(),
            app_id: req.app.clone(),
            phase: phase.to_string(),
            stage_dir: app_stage.clone(),
            container_id: container_id.clone(),
            dry_run: false,
        };

        let mut hook_outcomes: Vec<HookOutcome> = Vec::new();
        let mut restore_ran = false;

        // pre_restore hooks
        if let Some(hooks) = &effective {
            for spec in &hooks.pre_restore {
                check_cancel(token)?;
                let outcome = self.hooks.run(spec, &env("pre_restore"), log).await?;
                let ok = outcome.success;
                let detail = outcome.detail.clone().unwrap_or_else(|| "pre_restore hook failed".into());
                hook_outcomes.push(outcome);
                if !ok {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(BmsError::PreHookFailed { app: req.app.clone(), detail });
                }
            }
        }

        // Copy restored files back to their original absolute locations.
        let files = collect_restore_files(&app_data)?;
        let mut restored = 0u64;
        let mut bytes = 0u64;
        for (rel, src) in &files {
            check_cancel(token)?;
            let dest = PathBuf::from("/").join(rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            bytes += std::fs::copy(src, &dest)?;
            restored += 1;
            log.info(format!("restored {} -> {}", rel.display(), dest.display()));
        }
        log.event(
            "info",
            "restore",
            format!("restored {} file(s) ({} bytes) for app '{}'", restored, bytes, req.app),
        );

        // Optional plugin-supplied restore command (recorded in the snapshot
        // for schema >= 2, otherwise taken from the current plugin).
        if let Some(restore_spec) = &restore_spec {
            check_cancel(token)?;
            let outcome = self
                .hooks
                .run(&restore_spec.to_hook_spec(), &env("restore"), log)
                .await?;
            let ok = outcome.success;
            let detail = outcome
                .detail
                .clone()
                .unwrap_or_else(|| "plugin restore command failed".into());
            restore_ran = true;
            hook_outcomes.push(outcome);
            if !ok {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(BmsError::PostHookFailed { app: req.app.clone(), detail });
            }
        }

        // post_restore hooks
        if let Some(hooks) = &effective {
            for spec in &hooks.post_restore {
                check_cancel(token)?;
                let outcome = self.hooks.run(spec, &env("post_restore"), log).await?;
                let ok = outcome.success;
                let detail = outcome
                    .detail
                    .clone()
                    .unwrap_or_else(|| "post_restore hook failed".into());
                hook_outcomes.push(outcome);
                if !ok {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(BmsError::PostHookFailed { app: req.app.clone(), detail });
                }
            }
        }

        let _ = std::fs::remove_dir_all(&staging);

        Ok(RestoreOutcome::Completed(RestoreReport {
            run_id: req.run_id.clone(),
            app: req.app.clone(),
            snapshot,
            target: target_name,
            files_restored: restored,
            bytes_restored: bytes,
            verified_files,
            restore_command_ran: restore_ran,
            hook_outcomes: hook_outcomes.iter().map(|o| o.to_summary()).collect(),
        }))
    }

    async fn build_restore_plan(
        &self,
        plugins: &PluginRegistry,
        target_name: &str,
        target: &TargetConfig,
        snapshot: &SnapshotRef,
        req: &RestoreRequest,
        log: &LogSink,
        token: &CancellationToken,
    ) -> Result<RestorePlan> {
        check_cancel(token)?;
        let backend = self.backend(target)?;
        let staging = self.state.tmp_dir().join(format!("plan-{}", req.run_id));
        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        std::fs::create_dir_all(&staging)?;
        let pull = PullRequest { target: target.clone(), snapshot: snapshot.clone(), dest_dir: staging.clone() };
        let report = backend.pull(&pull, log).await?;
        let root = report.root;
        let verified_files = if req.skip_verify { 0 } else { verify::verify_checksums(&root)? };

        let app_data = root.join("apps").join(&req.app).join("data");
        if !app_data.is_dir() {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(BmsError::SyncFailed(format!(
                "snapshot '{}' does not contain app '{}'",
                snapshot.id, req.app
            )));
        }
        let files = collect_restore_files(&app_data)?;
        let plan_files: Vec<RestoreFilePlan> = files
            .iter()
            .map(|(rel, _)| {
                let destination = PathBuf::from("/").join(rel);
                RestoreFilePlan {
                    source: rel.display().to_string(),
                    destination: destination.display().to_string(),
                    action: if destination.exists() { "overwrite".into() } else { "create".into() },
                }
            })
            .collect();

        let manifest = verify::read_manifest(&root.join("manifest.json"));
        let manifest_app = manifest
            .as_ref()
            .and_then(|m| m.apps.iter().find(|a| a.app_id == req.app).cloned());
        let plugin_id = manifest_app
            .as_ref()
            .map(|a| a.plugin.clone())
            .unwrap_or_else(|| req.app.clone());
        let plugin = plugins.get(&plugin_id);
        let app_override = self.config().apps.get(&req.app).cloned().unwrap_or_default();
        let use_snapshot_behavior = manifest
            .as_ref()
            .map(|m| m.schema_version >= 2)
            .unwrap_or(false)
            && manifest_app.is_some();
        let effective: Option<HookSet> = if use_snapshot_behavior {
            Some(
                manifest_app
                    .as_ref()
                    .and_then(|m| m.restore_hooks.clone())
                    .unwrap_or_default(),
            )
        } else {
            plugin.map(|p| effective_hooks(p, &app_override))
        };
        let restore_spec: Option<RestoreSpec> = if use_snapshot_behavior {
            manifest_app.as_ref().and_then(|m| m.restore.clone())
        } else {
            plugin.and_then(|p| p.restore.clone())
        };

        let plan = RestorePlan {
            run_id: req.run_id.clone(),
            app: req.app.clone(),
            target: target_name.to_string(),
            snapshot: snapshot.clone(),
            files: plan_files,
            pre_restore: effective
                .as_ref()
                .map(|h| h.pre_restore.iter().map(|h| h.describe()).collect())
                .unwrap_or_default(),
            restore_command: restore_spec.as_ref().map(|r| r.command.clone()),
            restore_command_context: restore_spec
                .as_ref()
                .map(|r| r.context.as_str().to_string()),
            post_restore: effective
                .as_ref()
                .map(|h| h.post_restore.iter().map(|h| h.describe()).collect())
                .unwrap_or_default(),
            verified_files,
            checksum_verified: !req.skip_verify,
        };
        let _ = std::fs::remove_dir_all(&staging);
        Ok(plan)
    }
}

fn resolve_docker_socket(config: &Config) -> Option<PathBuf> {
    if let Ok(s) = std::env::var("BACKMYSTACK_DOCKER_SOCKET") {
        if !s.trim().is_empty() {
            return Some(PathBuf::from(s));
        }
    }
    if let Some(p) = &config.docker_socket {
        return Some(p.clone());
    }
    Some(PathBuf::from("/var/run/docker.sock"))
}

fn check_cancel(token: &CancellationToken) -> Result<()> {
    if token.is_cancelled() {
        Err(BmsError::Aborted("cancelled by user".into()))
    } else {
        Ok(())
    }
}

async fn discover_container_id(engine: &Engine, app_id: &str) -> Option<String> {
    let discovery = engine.discover().await.ok()?;
    let app = discovery.apps.iter().find(|a| a.app_id == app_id)?;
    app.entity.as_ref().map(|e| e.id.clone())
}

/// Collect files under an app's `data/` directory as (relative path, absolute source).
fn collect_restore_files(data_dir: &Path) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(data_dir).into_iter().filter_map(|e| e.ok()) {
        if entry.file_type().is_file() {
            let rel = entry
                .path()
                .strip_prefix(data_dir)
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|_| entry.path().to_path_buf());
            files.push((rel, entry.path().to_path_buf()));
        }
    }
    files.sort();
    Ok(files)
}

fn select_snapshot(snapshots: &[SnapshotRef], requested: Option<&str>) -> Result<SnapshotRef> {
    if snapshots.is_empty() {
        return Err(BmsError::SyncFailed(
            "no snapshots found on target".into(),
        ));
    }
    match requested {
        Some(id) if id != "latest" => {
            let found = snapshots.iter().find(|s| {
                s.id == id
                    || s.id.starts_with(id)
                    || s.run_id.as_deref() == Some(id)
            });
            found.cloned().ok_or_else(|| {
                BmsError::SyncFailed(format!("snapshot '{id}' not found on target"))
            })
        }
        _ => Ok(snapshots[0].clone()),
    }
}

fn hook_descriptions(hooks: &HookSet, restore: Option<&RestoreSpec>) -> Vec<String> {
    let mut out = Vec::new();
    for (phase, list) in [
        ("pre_backup", &hooks.pre_backup),
        ("post_backup", &hooks.post_backup),
        ("pre_restore", &hooks.pre_restore),
        ("post_restore", &hooks.post_restore),
    ] {
        for h in list {
            out.push(format!("{phase}:{}", h.describe()));
        }
    }
    if let Some(r) = restore {
        out.push(format!("restore:{}:{}", r.context.as_str(), r.command.join(" ")));
    }
    out
}

fn plan_app(app: &ResolvedApp) -> PlanApp {
    PlanApp {
        app_id: app.app_id.clone(),
        plugin: app.plugin.id.clone(),
        plugin_version: Some(app.plugin.version.clone()),
        entity: app.entity.as_ref().map(|e| PlannedEntity {
            runtime: e.runtime,
            id: e.id.clone(),
            name: e.name.clone(),
            image: e.image.clone(),
        }),
        include_paths: app.include_paths.clone(),
        exclude_paths: app.exclude_paths.clone(),
        using_fallback: app.using_fallback,
        upgrade: app.upgrade.clone(),
        pre_backup: app.hooks.pre_backup.iter().map(|h| h.describe()).collect(),
        post_backup: app.hooks.post_backup.iter().map(|h| h.describe()).collect(),
        restore_command: app.plugin.restore.as_ref().map(|r| r.command.clone()),
    }
}

// ---------- Request / response types ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRequest {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    /// Proceed despite unaccepted breaking plugin upgrades.
    #[serde(default)]
    pub accept_plugin_upgrade: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreRequest {
    #[serde(default)]
    pub run_id: String,
    pub app: String,
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub yes: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub skip_verify: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryResult {
    pub host_id: String,
    pub entities: Vec<DiscoveredEntity>,
    pub apps: Vec<ResolvedApp>,
    pub unmapped: Vec<UnmappedWarning>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedEntity {
    pub runtime: RuntimeKind,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub image: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanApp {
    pub app_id: String,
    pub plugin: String,
    #[serde(default)]
    pub plugin_version: Option<String>,
    pub entity: Option<PlannedEntity>,
    pub include_paths: Vec<PathBuf>,
    pub exclude_paths: Vec<PathBuf>,
    #[serde(default)]
    pub using_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade: Option<PluginUpgrade>,
    pub pre_backup: Vec<String>,
    pub post_backup: Vec<String>,
    #[serde(default)]
    pub restore_command: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DryRunPlan {
    pub run_id: String,
    pub host_id: String,
    pub target: String,
    pub target_kind: String,
    pub snapshot_id: String,
    pub snapshot_path: String,
    pub apps: Vec<PlanApp>,
    pub unmapped: Vec<UnmappedWarning>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupReport {
    pub run_id: String,
    pub snapshot: sync::SyncReport,
    pub snapshot_timestamp: DateTime<Utc>,
    pub apps: Vec<String>,
    pub hook_outcomes: Vec<HookOutcomeSummary>,
    pub unmapped: Vec<UnmappedWarning>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BackupOutcome {
    DryRun(DryRunPlan),
    Completed(BackupReport),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreFilePlan {
    pub source: String,
    pub destination: String,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestorePlan {
    pub run_id: String,
    pub app: String,
    pub target: String,
    pub snapshot: SnapshotRef,
    pub files: Vec<RestoreFilePlan>,
    pub pre_restore: Vec<String>,
    #[serde(default)]
    pub restore_command: Option<Vec<String>>,
    #[serde(default)]
    pub restore_command_context: Option<String>,
    pub post_restore: Vec<String>,
    pub verified_files: usize,
    pub checksum_verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreReport {
    pub run_id: String,
    pub app: String,
    pub snapshot: SnapshotRef,
    pub target: String,
    pub files_restored: u64,
    pub bytes_restored: u64,
    pub verified_files: usize,
    pub restore_command_ran: bool,
    pub hook_outcomes: Vec<HookOutcomeSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RestoreOutcome {
    DryRun(RestorePlan),
    Completed(RestoreReport),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(id: &str, run: &str) -> SnapshotRef {
        SnapshotRef {
            id: id.into(),
            run_id: Some(run.into()),
            host_id: None,
            timestamp: None,
            apps: vec!["demo".into()],
            has_config: false,
            location: format!("/tmp/{id}"),
            backend: "rsync".into(),
        }
    }

    #[test]
    fn selects_snapshot_by_id_run_or_latest() {
        let snaps = vec![snap("snap-b", "run-2"), snap("snap-a", "run-1")];
        assert_eq!(select_snapshot(&snaps, None).unwrap().id, "snap-b");
        assert_eq!(select_snapshot(&snaps, Some("latest")).unwrap().id, "snap-b");
        assert_eq!(select_snapshot(&snaps, Some("run-1")).unwrap().id, "snap-a");
        assert!(select_snapshot(&snaps, Some("nope")).is_err());
        assert!(select_snapshot(&[], None).is_err());
    }

    #[test]
    fn plan_app_lists_hooks_and_restore() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let manifest = reg.get("postgres").unwrap().clone();
        let hooks = effective_hooks(&manifest, &Default::default());
        let app = ResolvedApp {
            app_id: "postgres".into(),
            entity: None,
            plugin: manifest,
            include_paths: vec![PathBuf::from("/var/lib/postgresql")],
            exclude_paths: Vec::new(),
            hooks,
            using_fallback: false,
            upgrade: None,
        };
        let plan = plan_app(&app);
        assert_eq!(plan.plugin, "postgres");
        assert!(plan.pre_backup.iter().any(|h| h.contains("pg_dump")));
        assert!(plan.restore_command.is_some());
    }
}
