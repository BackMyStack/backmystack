//! `/api/v1/*` handlers: thin adapters onto `ActionService` and the shared state.

use crate::actions::{all_actions, ActionService};
use crate::config::Config;
use crate::error::BmsError;
use crate::plugin::{
    parse_manifest, repo_plugin_path, to_yaml, user_plugin_path, validate_manifest, Severity,
    BUILTIN_PLUGINS,
};
use crate::state::RunEvent;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::wrappers::BroadcastStream;

pub struct ApiError(pub BmsError);

impl From<BmsError> for ApiError {
    fn from(e: BmsError) -> Self {
        ApiError(e)
    }
}

impl From<std::io::Error> for ApiError {
    fn from(e: std::io::Error) -> Self {
        ApiError(BmsError::Io(e))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let code = self.0.exit_code();
        let status = match &self.0 {
            BmsError::Config(_) | BmsError::PluginInvalid(_) => StatusCode::BAD_REQUEST,
            BmsError::Discovery(_) => StatusCode::UNPROCESSABLE_ENTITY,
            BmsError::SyncFailed(_) => StatusCode::BAD_GATEWAY,
            BmsError::VerificationFailed(_) => StatusCode::UNPROCESSABLE_ENTITY,
            BmsError::Aborted(_) | BmsError::PluginUpgradeRequired { .. } => StatusCode::CONFLICT,
            BmsError::PreHookFailed { .. } | BmsError::PostHookFailed { .. } => StatusCode::BAD_GATEWAY,
            BmsError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (
            status,
            Json(json!({
                "error": self.0.to_string(),
                "exit_code": code,
            })),
        )
            .into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiError>;

fn parse_body(body: &Bytes) -> ApiResult<Value> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| ApiError(BmsError::Config(format!("invalid JSON body: {e}"))))
}

pub async fn list_actions() -> Json<Value> {
    Json(json!(all_actions()))
}

pub async fn execute_action(
    State(service): State<Arc<ActionService>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let params = parse_body(&body)?;
    let background = matches!(
        query.get("async").map(String::as_str),
        Some("1") | Some("true")
    );
    if background {
        let run_id = service.spawn_action(&id, params)?;
        return Ok(Json(json!({
            "run_id": run_id,
            "status": "running",
            "background": true,
        })));
    }
    let value = service.execute(&id, params).await?;
    Ok(Json(value))
}

/// Dashboard overview: resolved apps with last-backup status, discovery
/// results, plugins, targets and recent runs.
pub async fn overview(State(service): State<Arc<ActionService>>) -> ApiResult<Json<Value>> {
    let engine = &service.engine;
    let config = engine.config();
    let plugins = engine.plugins();
    let discovery = engine.discover().await?;

    let default_target = config.resolve_target(None).ok().map(|(n, _)| n);
    let targets: Vec<Value> = config
        .targets
        .iter()
        .map(|(name, t)| {
            json!({
                "name": name,
                "kind": t.kind,
                "path": t.path,
                "default": Some(name) == default_target.as_ref(),
            })
        })
        .collect();

    let (snapshots, snapshots_error) = match engine.list_snapshots(None).await {
        Ok(s) => (s, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };

    let config_backup = snapshots
        .iter()
        .filter(|s| s.has_config)
        .max_by(|a, b| a.timestamp.cmp(&b.timestamp))
        .map(|s| {
            json!({
                "snapshot_id": s.id,
                "run_id": s.run_id,
                "timestamp": s.timestamp,
                "host_id": s.host_id,
                "location": s.location,
                "backend": s.backend,
            })
        });

    let apps: Vec<Value> = discovery
        .apps
        .iter()
        .map(|app| {
            let last = snapshots
                .iter()
                .filter(|s| s.apps.iter().any(|a| a == &app.app_id))
                .max_by(|a, b| a.timestamp.cmp(&b.timestamp));
            json!({
                "app_id": app.app_id,
                "plugin": app.plugin.id,
                "plugin_name": app.plugin.name,
                "plugin_version": app.plugin.version,
                "entity": app.entity.as_ref().map(|e| json!({
                    "runtime": e.runtime,
                    "id": e.id,
                    "name": e.name,
                    "image": e.image,
                })),
                "include_paths": app.include_paths,
                "exclude_paths": app.exclude_paths,
                "using_fallback": app.using_fallback,
                "upgrade": app.upgrade,
                "has_restore": app.plugin.restore.is_some(),
                "restore_command": app.plugin.restore.as_ref().map(|r| r.command.clone()),
                "restore_context": app.plugin.restore.as_ref().map(|r| r.context.as_str()),
                "pre_backup": app.hooks.pre_backup.iter().map(|h| h.describe()).collect::<Vec<_>>(),
                "post_backup": app.hooks.post_backup.iter().map(|h| h.describe()).collect::<Vec<_>>(),
                "override": config.apps.get(&app.app_id),
                "last_backup": last.map(|s| json!({
                    "snapshot_id": s.id,
                    "run_id": s.run_id,
                    "timestamp": s.timestamp,
                    "host_id": s.host_id,
                    "location": s.location,
                    "backend": s.backend,
                })),
            })
        })
        .collect();

    let plugin_list: Vec<Value> = plugins
        .all()
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "version": p.version,
                "description": p.description,
                "has_restore": p.restore.is_some(),
                "include_paths": p.include_paths,
                "exclude_paths": p.exclude_paths,
                "source": plugins.source_of(&p.id).map(|s| s.to_string_lossy().to_string()),
                "builtin": BUILTIN_PLUGINS.iter().any(|(n, _)| *n == p.id),
                "repo_path": repo_plugin_path(&p.id).to_string_lossy().to_string(),
            })
        })
        .collect();

    let runs: Vec<Value> = service
        .state()
        .list_runs()
        .into_iter()
        .take(20)
        .map(|r| crate::actions::run_record_brief(&r))
        .collect();

    Ok(Json(json!({
        "host_id": discovery.host_id,
        "default_target": default_target,
        "targets": targets,
        "apps": apps,
        "unmapped": discovery.unmapped,
        "entities": discovery.entities,
        "plugins": plugin_list,
        "snapshots_count": snapshots.len(),
        "snapshots_error": snapshots_error,
        "config_backup": config_backup,
        "reload": engine.reload_info(),
        "runs": runs,
        "default_config_path": Config::path().to_string_lossy().to_string(),
        "repo_plugins_dir": crate::plugin::repo_plugins_dir().to_string_lossy().to_string(),
    })))
}

#[derive(Debug, Deserialize)]
pub struct RemoveAppRequest {
    pub app_id: String,
    #[serde(default)]
    pub plugin: Option<String>,
    #[serde(default)]
    pub entity: Option<String>,
}

/// Remove an app. Manual apps (no entity) are deleted from config; entity-backed
/// apps are disabled for that entity so they reappear in Discover as unmapped.
pub async fn remove_app(
    State(service): State<Arc<ActionService>>,
    Json(body): Json<RemoveAppRequest>,
) -> ApiResult<Json<Value>> {
    let app_id = body.app_id.trim().to_string();
    if app_id.is_empty() {
        return Err(ApiError(BmsError::Config("app_id is required".into())));
    }
    let mut cfg = service.engine.config();
    let existing = cfg.apps.get(&app_id).cloned();
    let entity = body
        .entity
        .clone()
        .filter(|e| !e.trim().is_empty())
        .or_else(|| existing.as_ref().and_then(|o| o.entity.clone()));
    let plugin = body
        .plugin
        .clone()
        .or_else(|| existing.as_ref().and_then(|o| o.plugin.clone()));

    let disabled_entity = match entity {
        Some(entity_name) => {
            let entry = cfg.apps.entry(app_id.clone()).or_default();
            entry.plugin = plugin;
            entry.entity = Some(entity_name.clone());
            entry.include_paths.clear();
            entry.exclude_paths.clear();
            entry.disabled = true;
            Some(entity_name)
        }
        None => {
            cfg.apps.remove(&app_id);
            None
        }
    };
    cfg.validate()?;
    let yaml = cfg.to_yaml()?;
    let path = Config::path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, &yaml)?;
    service.engine.replace_config(cfg);
    Ok(Json(json!({
        "removed": true,
        "app_id": app_id,
        "disabled_entity": disabled_entity,
        "saved": path.to_string_lossy().to_string(),
    })))
}

#[derive(Debug, Deserialize)]
pub struct AcceptUpgradeRequest {
    pub app_id: String,
    pub version: String,
    #[serde(default)]
    pub plugin: Option<String>,
}

/// Accept a breaking plugin upgrade for one app (stores apps.<id>.plugin_version).
pub async fn accept_upgrade(
    State(service): State<Arc<ActionService>>,
    Json(body): Json<AcceptUpgradeRequest>,
) -> ApiResult<Json<Value>> {
    if !crate::plugin::is_valid_version(&body.version) {
        return Err(ApiError(BmsError::Config(format!(
            "invalid plugin version '{}'",
            body.version
        ))));
    }
    let mut cfg = service.engine.config();
    let entry = cfg.apps.entry(body.app_id.clone()).or_default();
    if let Some(plugin) = &body.plugin {
        if entry.plugin.is_none() {
            entry.plugin = Some(plugin.clone());
        }
    }
    entry.disabled = false;
    entry.plugin_version = Some(body.version.clone());
    write_config(&service, cfg)?;
    Ok(Json(json!({
        "app_id": body.app_id,
        "accepted_version": body.version,
    })))
}

#[derive(Debug, Deserialize)]
pub struct PinAppRequest {
    pub app_id: String,
    pub plugin: String,
    #[serde(default)]
    pub entity: Option<String>,
    #[serde(default)]
    pub include_paths: Option<Vec<String>>,
    #[serde(default)]
    pub exclude_paths: Option<Vec<String>>,
    /// Per-app preset option overrides (merged over plugin preset defaults).
    #[serde(default)]
    pub hook_options: Option<BTreeMap<String, BTreeMap<String, String>>>,
    /// Full per-app hook override (replaces plugin hooks).
    #[serde(default)]
    pub hooks: Option<crate::plugin::HookSet>,
}

/// Pin an entity (or manual app) to a plugin in the config file.
pub async fn pin_app(
    State(service): State<Arc<ActionService>>,
    Json(body): Json<PinAppRequest>,
) -> ApiResult<Json<Value>> {
    let app_id = body.app_id.trim().to_string();
    if app_id.is_empty()
        || !app_id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(ApiError(BmsError::Config(
            "app_id must be a lowercase slug (a-z, 0-9, '-', '_')".into(),
        )));
    }
    if service.engine.plugins().get(&body.plugin).is_none() {
        return Err(ApiError(BmsError::PluginInvalid(format!(
            "unknown plugin '{}'",
            body.plugin
        ))));
    }
    let mut cfg = service.engine.config();
    let entry = cfg.apps.entry(app_id.clone()).or_default();
    if entry.plugin.as_deref() != Some(body.plugin.as_str()) {
        // Switching plugins invalidates any accepted version of the old plugin.
        entry.plugin_version = None;
    }
    entry.plugin = Some(body.plugin.clone());
    entry.disabled = false;
    if let Some(entity) = &body.entity {
        entry.entity = if entity.trim().is_empty() {
            None
        } else {
            Some(entity.trim().to_string())
        };
    }
    if let Some(paths) = body.include_paths {
        entry.include_paths = paths.into_iter().map(std::path::PathBuf::from).collect();
    }
    if let Some(paths) = body.exclude_paths {
        entry.exclude_paths = paths.into_iter().map(std::path::PathBuf::from).collect();
    }
    if let Some(hook_options) = body.hook_options {
        entry.hook_options = hook_options;
    }
    if let Some(hooks) = body.hooks {
        entry.hooks = Some(hooks);
    }
    cfg.validate()?;
    let yaml = cfg.to_yaml()?;
    let path = Config::path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, &yaml)?;
    service.engine.replace_config(cfg);
    Ok(Json(json!({
        "saved": path.to_string_lossy().to_string(),
        "app_id": app_id,
        "plugin": body.plugin,
    })))
}

pub async fn list_runs(State(service): State<Arc<ActionService>>) -> Json<Value> {
    let runs = service.state().list_runs();
    Json(json!(runs))
}

pub async fn get_run(
    State(service): State<Arc<ActionService>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let meta = service.state().load_meta(&id)?;
    let events = service.state().read_events(&id);
    Ok(Json(json!({"meta": meta, "events": events})))
}

pub async fn abort_run(
    State(service): State<Arc<ActionService>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let (status, body) = match service.abort(&id) {
        Ok(v) => (StatusCode::OK, v),
        Err(e) => {
            return Err(ApiError(e));
        }
    };
    Ok(Json(json!({"status": status.as_u16(), "result": body})))
}

/// SSE stream: replay persisted events then follow the live broadcast.
pub async fn run_events(
    State(service): State<Arc<ActionService>>,
    Path(id): Path<String>,
) -> ApiResult<Sse<impl futures::Stream<Item = std::result::Result<Event, Infallible>>>> {
    // Validate the run exists before streaming.
    let _ = service.state().load_meta(&id)?;
    let rx = service.state().subscribe();
    let replay = service.state().read_events(&id);

    let id_replay = id.clone();
    let replay_stream = futures::stream::iter(
        replay
            .into_iter()
            .filter(move |e| e.run_id == id_replay)
            .map(|e| Ok::<Event, Infallible>(to_sse_event(&e))),
    );

    let id_live = id.clone();
    let live_stream = BroadcastStream::new(rx).filter_map(move |item| {
        let id_live = id_live.clone();
        async move {
            match item {
                Ok(ev) if ev.run_id == id_live => Some(Ok(to_sse_event(&ev))),
                _ => None,
            }
        }
    });

    let stream = replay_stream.chain(live_stream);
    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

fn to_sse_event(ev: &RunEvent) -> Event {
    let data = serde_json::to_string(ev).unwrap_or_else(|_| "{}".to_string());
    Event::default().event("run-event").data(data)
}

fn write_config(service: &ActionService, cfg: Config) -> ApiResult<()> {
    cfg.validate()?;
    let yaml = cfg.to_yaml()?;
    let path = Config::path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, &yaml)?;
    service.engine.replace_config(cfg);
    Ok(())
}

fn schedule_snapshot(service: &ActionService) -> Value {
    serde_json::to_value(service.scheduler.snapshot(service))
        .unwrap_or_else(|_| json!({"active": false, "started": false, "schedules": []}))
}

pub async fn list_schedules(State(service): State<Arc<ActionService>>) -> Json<Value> {
    Json(schedule_snapshot(&service))
}

pub async fn put_schedule(
    State(service): State<Arc<ActionService>>,
    Path(name): Path<String>,
    Json(body): Json<crate::config::ScheduleConfig>,
) -> ApiResult<Json<Value>> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(ApiError(BmsError::Config(
            "schedule name must be a lowercase slug (a-z, 0-9, '-', '_')".into(),
        )));
    }
    crate::scheduler::parse_cron(&body.cron)
        .map_err(|e| ApiError(BmsError::Config(format!("schedule '{name}': {e}"))))?;
    let mut cfg = service.engine.config();
    cfg.schedules.insert(name.clone(), body);
    write_config(&service, cfg)?;
    Ok(Json(schedule_snapshot(&service)))
}

pub async fn delete_schedule(
    State(service): State<Arc<ActionService>>,
    Path(name): Path<String>,
) -> ApiResult<Json<Value>> {
    let mut cfg = service.engine.config();
    if cfg.schedules.remove(&name).is_none() {
        return Err(ApiError(BmsError::Config(format!(
            "schedule '{name}' not found"
        ))));
    }
    write_config(&service, cfg)?;
    Ok(Json(schedule_snapshot(&service)))
}

#[derive(Debug, Deserialize)]
pub struct ToggleScheduleRequest {
    pub enabled: bool,
}

pub async fn toggle_schedule(
    State(service): State<Arc<ActionService>>,
    Path(name): Path<String>,
    Json(body): Json<ToggleScheduleRequest>,
) -> ApiResult<Json<Value>> {
    let mut cfg = service.engine.config();
    let entry = cfg
        .schedules
        .get_mut(&name)
        .ok_or_else(|| ApiError(BmsError::Config(format!("schedule '{name}' not found"))))?;
    entry.enabled = body.enabled;
    write_config(&service, cfg)?;
    Ok(Json(schedule_snapshot(&service)))
}

pub async fn list_plugins(State(service): State<Arc<ActionService>>) -> Json<Value> {
    let registry = service.engine.plugins();
    let plugins: Vec<Value> = registry
        .all()
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "version": p.version,
                "has_restore": p.restore.is_some(),
                "source": registry.source_of(&p.id).map(|s| s.to_string_lossy().to_string()),
                "builtin": BUILTIN_PLUGINS.iter().any(|(n, _)| *n == p.id),
            })
        })
        .collect();
    Json(json!({"plugins": plugins}))
}

pub async fn get_plugin(
    State(service): State<Arc<ActionService>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let registry = service.engine.plugins();
    let manifest = registry
        .get(&id)
        .ok_or_else(|| ApiError(BmsError::PluginInvalid(format!("unknown plugin '{id}'"))))?;
    let yaml = to_yaml(manifest)?;
    Ok(Json(json!({
        "id": id,
        "yaml": yaml,
        "source": registry.source_of(&id).map(|s| s.to_string_lossy().to_string()),
        "path": repo_plugin_path(&id).to_string_lossy().to_string(),
        "config_path": user_plugin_path(&id).to_string_lossy().to_string(),
    })))
}

pub async fn put_plugin(
    State(service): State<Arc<ActionService>>,
    Path(id): Path<String>,
    body: String,
) -> ApiResult<Json<Value>> {
    let manifest = parse_manifest(&body)?;
    let issues = validate_manifest(&manifest);
    let errors: Vec<String> = issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .map(|i| i.message.clone())
        .collect();
    if !errors.is_empty() {
        return Err(ApiError(BmsError::PluginInvalid(errors.join("; "))));
    }
    if manifest.id != id {
        return Err(ApiError(BmsError::PluginInvalid(format!(
            "manifest id '{}' does not match path id '{id}'",
            manifest.id
        ))));
    }
    // New/edited plugins are written into the repository plugins directory as
    // `plugins/<id>/plugin.yaml` (overridable with BACKMYSTACK_PLUGINS_DIR).
    let path = repo_plugin_path(&id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, &body)?;
    service.engine.reload_plugins()?;
    let warnings: Vec<&str> = issues
        .iter()
        .filter(|i| i.severity == Severity::Warning)
        .map(|i| i.message.as_str())
        .collect();
    Ok(Json(json!({
        "saved": path.to_string_lossy().to_string(),
        "warnings": warnings,
    })))
}

fn targets_value(service: &ActionService) -> Value {
    let cfg = service.engine.config();
    let targets: Vec<Value> = cfg
        .targets
        .iter()
        .map(|(name, t)| {
            json!({
                "name": name,
                "kind": t.kind,
                "path": t.path,
                "options": t.options,
                "env": t.env,
                "retention": t.retention,
                "warnings": crate::sync::restic::target_warnings(t),
            })
        })
        .collect();
    json!({
        "default_target": cfg.default_target,
        "targets": targets,
        "default_retention": cfg.default_retention,
        "tools": crate::tools::detect_tools(),
    })
}

pub async fn config_snapshots(
    State(service): State<Arc<ActionService>>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    #[derive(Deserialize)]
    struct Req {
        #[serde(default)]
        target: Option<crate::engine::PromptTarget>,
    }
    let req: Req = if body.is_empty() {
        Req { target: None }
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError(BmsError::Config(format!("invalid JSON body: {e}"))))?
    };
    let out = service
        .engine
        .list_config_snapshots(req.target.as_ref())
        .await?;
    serde_json::to_value(out)
        .map(Json)
        .map_err(|e| ApiError(BmsError::Config(format!("serialize snapshots: {e}"))))
}

pub async fn config_restore(
    State(service): State<Arc<ActionService>>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let params = parse_body(&body)?;
    let req: crate::engine::ConfigRestoreRequest = serde_json::from_value(params)
        .map_err(|e| ApiError(BmsError::Config(format!("restore config params: {e}"))))?;
    if req.snapshot.trim().is_empty() {
        return Err(ApiError(BmsError::Config(
            "config restore requires a snapshot id".into(),
        )));
    }
    let out = service.restore_config(req).await?;
    serde_json::to_value(out)
        .map(Json)
        .map_err(|e| ApiError(BmsError::Config(format!("serialize restore result: {e}"))))
}

pub async fn get_targets(State(service): State<Arc<ActionService>>) -> ApiResult<Json<Value>> {
    Ok(Json(targets_value(&service)))
}

#[derive(Debug, Deserialize)]
pub struct PutTargetsRequest {
    #[serde(default)]
    pub default_target: Option<String>,
    pub targets: BTreeMap<String, crate::config::TargetConfig>,
}

pub async fn put_targets(
    State(service): State<Arc<ActionService>>,
    Json(body): Json<PutTargetsRequest>,
) -> ApiResult<Json<Value>> {
    for name in body.targets.keys() {
        if name.trim().is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(ApiError(BmsError::Config(format!(
                "target name '{name}' must contain only letters, digits, '-', '_' or '.'"
            ))));
        }
    }
    for (name, target) in &body.targets {
        let warnings = crate::sync::restic::target_warnings(target);
        if !warnings.is_empty() {
            return Err(ApiError(BmsError::Config(format!(
                "target '{name}': {}",
                warnings.join(" ")
            ))));
        }
    }
    let mut cfg = service.engine.config();
    cfg.targets = body.targets;
    cfg.default_target = body
        .default_target
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    write_config(&service, cfg)?;
    Ok(Json(targets_value(&service)))
}

pub async fn generate_target_password(
    State(_service): State<Arc<ActionService>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("target");
    let (path, password) = crate::secrets::generate_restic_password_file(name)?;
    Ok(Json(json!({
        "password_file": path.to_string_lossy().to_string(),
        "password": password,
    })))
}

#[derive(Debug, Deserialize)]
pub struct ValidateTargetEntry {
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub target: crate::config::TargetConfig,
}

#[derive(Debug, Deserialize)]
pub struct ValidateTargetsRequest {
    pub targets: Vec<ValidateTargetEntry>,
}

/// Live validation for the target editor: returns per-target warnings in the
/// same order as the submitted array.
pub async fn validate_targets(
    Json(body): Json<ValidateTargetsRequest>,
) -> ApiResult<Json<Value>> {
    let results: Vec<Value> = body
        .targets
        .iter()
        .map(|entry| {
            let warnings = crate::sync::restic::target_warnings(&entry.target);
            json!({
                "name": entry.name,
                "ok": warnings.is_empty(),
                "warnings": warnings,
            })
        })
        .collect();
    Ok(Json(json!({"results": results})))
}

pub async fn get_retention(State(service): State<Arc<ActionService>>) -> ApiResult<Json<Value>> {
    let cfg = service.engine.config();
    Ok(Json(json!({"default_retention": cfg.default_retention})))
}

pub async fn put_retention(
    State(service): State<Arc<ActionService>>,
    Json(body): Json<crate::config::RetentionConfig>,
) -> ApiResult<Json<Value>> {
    let mut cfg = service.engine.config();
    cfg.default_retention = body;
    write_config(&service, cfg)?;
    Ok(Json(json!({"default_retention": service.engine.config().default_retention})))
}

pub async fn get_config(State(service): State<Arc<ActionService>>) -> ApiResult<Json<Value>> {
    let path = Config::path();
    let yaml = if path.exists() {
        std::fs::read_to_string(&path)?
    } else {
        service.engine.config().to_yaml()?
    };
    Ok(Json(json!({
        "yaml": yaml,
        "path": path.to_string_lossy().to_string(),
    })))
}

pub async fn put_config(
    State(service): State<Arc<ActionService>>,
    body: String,
) -> ApiResult<Json<Value>> {
    let cfg = Config::from_yaml(&body)?;
    let path = Config::path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, &body)?;
    service.engine.replace_config(cfg);
    Ok(Json(json!({"saved": path.to_string_lossy().to_string()})))
}
