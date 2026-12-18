//! Shared Action Registry: the single source of truth for CLI, Web UI and docs.
//!
//! Every operation executes through `ActionService`, which persists a run record,
//! streams `RunEvent`s (JSONL + broadcast) and applies the shared exit-code mapping.

pub mod docs_export;

use crate::engine::{
    BackupOutcome, BackupRequest, DiscoveryResult, Engine, RestoreOutcome, RestoreRequest,
};
use crate::error::{BmsError, Result};
use crate::plugin::{lint_file, validate_manifest, LintReport, PluginRegistry};
use crate::state::{RunRecord, RunStatus, StateStore};
use chrono::Utc;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Metadata for one user-facing action (drives CLI docs + Web UI).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ActionSpec {
    pub id: &'static str,
    pub cli_command: &'static str,
    pub http_method: &'static str,
    pub http_path: &'static str,
    pub summary: &'static str,
    pub hook_phases: &'static [&'static str],
    pub exit_codes: &'static [(u8, &'static str)],
    pub sample_dry_run: &'static str,
}

pub const EXIT_CODES: &[(u8, &str)] = &[
    (0, "success"),
    (1, "io error"),
    (2, "config or plugin validation error"),
    (3, "discovery error"),
    (4, "pre-hook failed (run aborted before sync)"),
    (5, "sync failed"),
    (6, "post-hook failed (snapshot preserved)"),
    (7, "checksum verification failed"),
    (8, "plugin upgrade requires confirmation"),
    (130, "run aborted"),
];

pub fn all_actions() -> Vec<ActionSpec> {
    vec![
        ActionSpec {
            id: "backup.run",
            cli_command: "bms backup [app...] [--target <name>] [--dry-run]",
            http_method: "POST",
            http_path: "/api/v1/actions/backup.run",
            summary: "Discover/resolve apps, run pre_backup hooks, stage paths, push a snapshot to the target and run post_backup hooks.",
            hook_phases: &["pre_backup", "post_backup"],
            exit_codes: EXIT_CODES,
            sample_dry_run: r#"{
  "run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "host_id": "nas",
  "target": "local",
  "target_kind": "rsync",
  "snapshot_id": "2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "snapshot_path": "/srv/backups/nas/2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "apps": [
    {
      "app_id": "postgres-db",
      "plugin": "postgres",
      "entity": null,
      "include_paths": ["/var/lib/postgresql"],
      "exclude_paths": ["/var/lib/postgresql/data/pg_wal"],
      "pre_backup": ["preset:pg_dump[database=postgres,user=postgres]"],
      "post_backup": [],
      "restore_command": ["sh", "-c", "echo \"postgres: database rehydrated via post_restore hook\""]
    }
  ],
  "unmapped": []
}"#,
        },
        ActionSpec {
            id: "restore.app",
            cli_command: "bms restore <app> [--snapshot <id>] [--target <name>] [--yes] [--dry-run] [--skip-verify]",
            http_method: "POST",
            http_path: "/api/v1/actions/restore.app",
            summary: "Verify snapshot checksums, run pre_restore hooks, copy app data back to host paths, run the plugin's optional restore command and post_restore hooks.",
            hook_phases: &["pre_restore", "restore", "post_restore"],
            exit_codes: EXIT_CODES,
            sample_dry_run: r#"{
  "run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "app": "immich",
  "target": "local",
  "snapshot": {
    "id": "2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV",
    "run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
    "host_id": "nas",
    "apps": ["immich"],
    "location": "/srv/backups/nas/2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV",
    "backend": "rsync"
  },
  "files": [
    {"source": "usr/src/app/upload/photo.jpg", "destination": "/usr/src/app/upload/photo.jpg", "action": "overwrite"}
  ],
  "pre_restore": [],
  "restore_command": ["sh", "-c", "echo \"immich: upload directory restored\""],
  "restore_command_context": "container",
  "post_restore": ["exec:container:sh -c echo \"immich: files restored\""],
  "verified_files": 1,
  "checksum_verified": true
}"#,
        },
        ActionSpec {
            id: "discover.scan",
            cli_command: "bms discover [--json]",
            http_method: "POST",
            http_path: "/api/v1/actions/discover.scan",
            summary: "Probe Docker/Podman sockets, Proxmox and host AppStore paths and resolve entities against plugins (unmapped entities are warned, never dropped).",
            hook_phases: &[],
            exit_codes: EXIT_CODES,
            sample_dry_run: r#"{
  "host_id": "nas",
  "entities": [],
  "apps": [
    {"app_id": "demo", "entity": null, "plugin": {"id": "postgres", "name": "PostgreSQL"}, "include_paths": ["/srv/demo"], "exclude_paths": []}
  ],
  "unmapped": []
}"#,
        },
        ActionSpec {
            id: "plugin.lint",
            cli_command: "bms plugin lint [path]",
            http_method: "POST",
            http_path: "/api/v1/actions/plugin.lint",
            summary: "Validate plugin manifests (schema, slug, matchers, preset options, shell-hook warnings) and return errors + warnings.",
            hook_phases: &[],
            exit_codes: EXIT_CODES,
            sample_dry_run: r#"{
  "reports": [
    {"plugin": "postgres", "issues": []}
  ],
  "errors": 0,
  "warnings": 0
}"#,
        },
        ActionSpec {
            id: "plugin.list",
            cli_command: "bms plugin list",
            http_method: "GET",
            http_path: "/api/v1/actions/plugin.list",
            summary: "List loaded plugin manifests (built-in, user and workspace) with their versions and restore-command availability.",
            hook_phases: &[],
            exit_codes: EXIT_CODES,
            sample_dry_run: r#"{
  "plugins": [
    {"id": "postgres", "name": "PostgreSQL", "version": "1.0.0", "has_restore": true}
  ]
}"#,
        },
        ActionSpec {
            id: "snapshots.list",
            cli_command: "bms snapshots list [--target <name>]",
            http_method: "GET",
            http_path: "/api/v1/actions/snapshots.list",
            summary: "List snapshots available on the resolved target (local layout scan or restic snapshots).",
            hook_phases: &[],
            exit_codes: EXIT_CODES,
            sample_dry_run: r#"{
  "target": "local",
  "snapshots": [
    {"id": "2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV", "run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "host_id": "nas", "apps": ["postgres"], "backend": "rsync", "location": "/srv/backups/nas/2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV"}
  ]
}"#,
        },
        ActionSpec {
            id: "run.abort",
            cli_command: "bms abort <run-id>",
            http_method: "POST",
            http_path: "/api/v1/actions/run.abort",
            summary: "Cancel an active run via its CancellationToken; the run ends with exit code 130.",
            hook_phases: &[],
            exit_codes: EXIT_CODES,
            sample_dry_run: r#"{"run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "aborted": true}"#,
        },
        ActionSpec {
            id: "docs.export",
            cli_command: "bms docs export --out <dir>",
            http_method: "POST",
            http_path: "/api/v1/actions/docs.export",
            summary: "Generate VitePress Markdown action reference pages from the shared Action Registry.",
            hook_phases: &[],
            exit_codes: EXIT_CODES,
            sample_dry_run: r#"{"out": "docs/reference/actions", "files": ["index.md", "backup-run.md"]}"#,
        },
    ]
}

pub fn find_action(id: &str) -> Option<ActionSpec> {
    all_actions().into_iter().find(|a| a.id == id)
}

/// Shared service executed by both the CLI and the Web API.
pub struct ActionService {
    pub engine: Arc<Engine>,
    pub state: StateStore,
    pub scheduler: Arc<crate::scheduler::Scheduler>,
}

impl ActionService {
    pub fn new(engine: Arc<Engine>) -> Self {
        let state = engine.state.clone();
        let scheduler = Arc::new(crate::scheduler::Scheduler::new(state.clone()));
        Self { engine, state, scheduler }
    }

    pub fn state(&self) -> StateStore {
        self.state.clone()
    }

    /// Restore configuration bundle from a snapshot (records a run).
    pub async fn restore_config(
        &self,
        req: crate::engine::ConfigRestoreRequest,
    ) -> Result<crate::engine::ConfigRestoreOutcome> {
        let record = self.state.create_run("config.restore")?;
        self.state.save_meta(&record)?;
        let token = CancellationToken::new();
        self.state.register_token(record.id.clone(), token.clone());
        let log = self.state.log_sink(&record.id);
        let outcome = self.engine.restore_config(&req, &log, &token).await;

        let mut result_record = record.clone();
        result_record.finished_at = Some(Utc::now());
        match outcome {
            Ok(value) => {
                result_record.status = RunStatus::Succeeded;
                result_record.exit_code = Some(0);
                result_record.summary = serde_json::to_value(&value).unwrap_or(Value::Null);
                self.state.save_meta(&result_record)?;
                self.state.finish_run(&record.id);
                Ok(value)
            }
            Err(e) => {
                result_record.status = if e.exit_code() == 130 {
                    RunStatus::Aborted
                } else {
                    RunStatus::Failed
                };
                result_record.exit_code = Some(e.exit_code());
                result_record.error = Some(e.to_string());
                let _ = self.state.save_meta(&result_record);
                log.event("error", "run", format!("config.restore failed: {e}"));
                self.state.finish_run(&record.id);
                Err(e)
            }
        }
    }

    /// Cancel an active run.
    pub fn abort(&self, run_id: &str) -> Result<Value> {
        if self.state.cancel(run_id) {
            Ok(json!({"run_id": run_id, "aborted": true}))
        } else {
            Err(BmsError::Aborted(format!(
                "run '{run_id}' is not active (already finished or unknown)"
            )))
        }
    }

    fn create_record(&self, action_id: &str, params: &Value) -> Result<RunRecord> {
        let mut record = self.state.create_run(action_id)?;
        record.dry_run = params
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        self.state.save_meta(&record)?;
        Ok(record)
    }

    /// Execute an action by id with JSON parameters (synchronous).
    pub async fn execute(&self, action_id: &str, params: Value) -> Result<Value> {
        if find_action(action_id).is_none() {
            return Err(BmsError::Config(format!("unknown action '{action_id}'")));
        }
        if action_id == "run.abort" {
            let run_id = params
                .get("run_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| BmsError::Config("run.abort requires a 'run_id'".into()))?;
            return self.abort(run_id);
        }
        let record = self.create_record(action_id, &params)?;
        self.run_record(record, action_id, &params).await
    }

    /// Start an action in the background and return its run id immediately so
    /// clients can follow live events via SSE.
    pub fn spawn_action(self: &Arc<Self>, action_id: &str, params: Value) -> Result<String> {
        if find_action(action_id).is_none() {
            return Err(BmsError::Config(format!("unknown action '{action_id}'")));
        }
        if action_id == "run.abort" {
            return Err(BmsError::Config(
                "run.abort cannot be started in the background".into(),
            ));
        }
        let record = self.create_record(action_id, &params)?;
        let run_id = record.id.clone();
        let service = self.clone();
        let action_owned = action_id.to_string();
        tokio::spawn(async move {
            let _ = service.run_record(record, &action_owned, &params).await;
        });
        Ok(run_id)
    }

    async fn run_record(&self, record: RunRecord, action_id: &str, params: &Value) -> Result<Value> {
        let token = CancellationToken::new();
        self.state.register_token(record.id.clone(), token.clone());
        let log = self.state.log_sink(&record.id);

        let outcome = self.dispatch(action_id, params, &log, &token).await;

        let mut result_record = record.clone();
        result_record.finished_at = Some(Utc::now());
        match outcome {
            Ok((value, special_exit)) => {
                let mut value = value;
                if let Value::Object(map) = &mut value {
                    map.insert("run_id".into(), json!(record.id));
                }
                result_record.status = if special_exit.is_some() {
                    RunStatus::Failed
                } else if record.dry_run {
                    RunStatus::DryRun
                } else {
                    RunStatus::Succeeded
                };
                result_record.exit_code = Some(special_exit.unwrap_or(0));
                result_record.summary = value.clone();
                self.state.save_meta(&result_record)?;
                self.state.finish_run(&record.id);
                Ok(value)
            }
            Err(e) => {
                result_record.status = if e.exit_code() == 130 {
                    RunStatus::Aborted
                } else {
                    RunStatus::Failed
                };
                result_record.exit_code = Some(e.exit_code());
                result_record.error = Some(e.to_string());
                let _ = self.state.save_meta(&result_record);
                log.event("error", "run", format!("{action_id} failed: {e}"));
                self.state.finish_run(&record.id);
                Err(e)
            }
        }
    }

    async fn dispatch(
        &self,
        action_id: &str,
        params: &Value,
        log: &crate::state::LogSink,
        token: &CancellationToken,
    ) -> Result<(Value, Option<u8>)> {
        match action_id {
            "backup.run" => {
                let req: BackupRequest = serde_json::from_value(params.clone())
                    .map_err(|e| BmsError::Config(format!("backup params: {e}")))?;
                let mut req = req;
                req.run_id = log.run_id.clone();
                let outcome = self.engine.backup(&req, log, token).await?;
                let value = match outcome {
                    BackupOutcome::DryRun(plan) => serde_json::to_value(plan),
                    BackupOutcome::Completed(report) => serde_json::to_value(report),
                }
                .map_err(|e| BmsError::Config(format!("serialize backup result: {e}")))?;
                Ok((value, None))
            }
            "restore.app" => {
                let mut req: RestoreRequest = serde_json::from_value(params.clone())
                    .map_err(|e| BmsError::Config(format!("restore params: {e}")))?;
                req.run_id = log.run_id.clone();
                if req.app.trim().is_empty() {
                    return Err(BmsError::Config("restore requires an 'app'".into()));
                }
                let outcome = self.engine.restore(&req, log, token).await?;
                let value = match outcome {
                    RestoreOutcome::DryRun(plan) => serde_json::to_value(plan),
                    RestoreOutcome::Completed(report) => serde_json::to_value(report),
                }
                .map_err(|e| BmsError::Config(format!("serialize restore result: {e}")))?;
                Ok((value, None))
            }
            "discover.scan" => {
                let result = self.engine.discover().await?;
                log.event(
                    "info",
                    "discover",
                    format!(
                        "discovered {} entities, resolved {} app(s), {} unmapped",
                        result.entities.len(),
                        result.apps.len(),
                        result.unmapped.len()
                    ),
                );
                for w in &result.unmapped {
                    log.warn(format!(
                        "unmapped {} '{}': {}",
                        serde_json::to_value(w.runtime)
                            .ok()
                            .and_then(|v| v.as_str().map(|s| s.to_string()))
                            .unwrap_or_else(|| "?".into()),
                        w.entity,
                        w.message
                    ));
                }
                let value = serde_json::to_value::<DiscoveryResult>(result)
                    .map_err(|e| BmsError::Config(format!("serialize discovery: {e}")))?;
                Ok((value, None))
            }
            "plugin.lint" => {
                let reports: Vec<LintReport> = if let Some(path) = params.get("path").and_then(|v| v.as_str()) {
                    vec![lint_file(&PathBuf::from(path))?]
                } else if let Some(yaml) = params.get("yaml").and_then(|v| v.as_str()) {
                    let manifest = crate::plugin::parse_manifest(yaml)?;
                    vec![LintReport {
                        plugin: Some(manifest.id.clone()),
                        issues: validate_manifest(&manifest),
                    }]
                } else {
                    self.engine.plugins().lint_all()
                };
                let errors: usize = reports.iter().map(|r| r.errors()).sum();
                let warnings: usize = reports.iter().map(|r| r.warnings()).sum();
                let value = json!({"reports": reports, "errors": errors, "warnings": warnings});
                // Validation errors surface as exit code 2 without discarding the report.
                Ok((value, if errors > 0 { Some(2) } else { None }))
            }
            "plugin.list" => {
                let registry: PluginRegistry = self.engine.plugins();
                let plugins: Vec<Value> = registry
                    .all()
                    .iter()
                    .map(|p| {
                        json!({
                            "id": p.id,
                            "name": p.name,
                            "version": p.version,
                            "api_version": p.api_version,
                            "has_restore": p.restore.is_some(),
                            "source": registry.source_of(&p.id).map(|s| s.to_string_lossy().to_string()),
                        })
                    })
                    .collect();
                Ok((json!({"plugins": plugins}), None))
            }
            "snapshots.list" => {
                let target = params.get("target").and_then(|v| v.as_str());
                let config = self.engine.config();
                let (tname, _) = config.resolve_target(target)?;
                let snaps = self.engine.list_snapshots(target).await?;
                Ok((json!({"target": tname, "snapshots": snaps}), None))
            }
            "docs.export" => {
                let out = params
                    .get("out")
                    .and_then(|v| v.as_str())
                    .unwrap_or("docs/reference/actions");
                let files = docs_export::export_with_site(&PathBuf::from(out), &all_actions())?;
                Ok((
                    json!({
                        "out": out,
                        "files": files
                            .iter()
                            .map(|p| p.to_string_lossy().to_string())
                            .collect::<Vec<_>>()
                    }),
                    None,
                ))
            }
            other => Err(BmsError::Config(format!("unknown action '{other}'"))),
        }
    }
}

/// Helper used by the CLI to summarise run records.
pub fn run_record_brief(record: &RunRecord) -> Value {
    json!({
        "run_id": record.id,
        "action": record.action,
        "status": record.status,
        "exit_code": record.exit_code,
        "dry_run": record.dry_run,
        "started_at": record.started_at,
        "finished_at": record.finished_at,
        "error": record.error,
    })
}
