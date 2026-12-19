//! Embedded web view (`bms serve`): axum API + SSE + zero-build SPA.

pub mod api;

use crate::actions::ActionService;
use crate::error::{BmsError, Result};
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use rust_embed::RustEmbed;
use std::sync::Arc;
use tower_http::trace::TraceLayer;

#[derive(RustEmbed)]
#[folder = "web/"]
struct Assets;

pub fn router(service: Arc<ActionService>) -> Router {
    Router::new()
        .route("/api/v1/actions", get(api::list_actions))
        .route("/api/v1/actions/{id}", post(api::execute_action))
        .route("/api/v1/overview", get(api::overview))
        .route("/api/v1/apps/pin", post(api::pin_app))
        .route("/api/v1/apps/remove", post(api::remove_app))
        .route("/api/v1/apps/accept-upgrade", post(api::accept_upgrade))
        .route("/api/v1/config/snapshots", post(api::config_snapshots))
        .route("/api/v1/config/restore", post(api::config_restore))
        .route("/api/v1/schedules", get(api::list_schedules))
        .route(
            "/api/v1/schedules/{name}",
            axum::routing::put(api::put_schedule).delete(api::delete_schedule),
        )
        .route("/api/v1/schedules/{name}/toggle", post(api::toggle_schedule))
        .route("/api/v1/runs", get(api::list_runs))
        .route("/api/v1/runs/{id}", get(api::get_run))
        .route("/api/v1/runs/{id}/abort", post(api::abort_run))
        .route("/api/v1/runs/{id}/events", get(api::run_events))
        .route("/api/v1/plugins", get(api::list_plugins))
        .route("/api/v1/plugins/{id}", get(api::get_plugin).put(api::put_plugin))
        .route("/api/v1/config", get(api::get_config).put(api::put_config))
        .route("/api/v1/targets", get(api::get_targets).put(api::put_targets))
        .route("/api/v1/targets/generate-password", post(api::generate_target_password))
        .route("/api/v1/targets/validate", post(api::validate_targets))
        .route("/api/v1/retention", get(api::get_retention).put(api::put_retention))
        .fallback(static_handler)
        .layer(TraceLayer::new_for_http())
        .with_state(service)
}

async fn static_handler(State(_service): State<Arc<ActionService>>, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({"error": "unknown API route"})),
        )
            .into_response();
    }
    let requested = if path.is_empty() { "index.html" } else { path };
    let asset = Assets::get(requested).or_else(|| Assets::get("index.html"));
    match asset {
        Some(file) => {
            let name = if Assets::get(requested).is_some() { requested } else { "index.html" };
            let mime = mime_guess::from_path(name).first_or_octet_stream();
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime.as_ref())
                .header(header::CACHE_CONTROL, "no-cache")
                .body(Body::from(file.data.into_owned()))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

/// Serve the web view until Ctrl-C, running the in-app scheduler.
pub async fn serve(service: ActionService, bind: &str, port: u16) -> Result<()> {
    let addr = format!("{bind}:{port}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| BmsError::Config(format!("cannot bind {addr}: {e}")))?;
    let service = Arc::new(service);
    service.scheduler.start(service.clone());
    crate::reload::spawn(service.clone());
    let schedule_count = service.engine.config().schedules.len();
    eprintln!(
        "bms serve: listening on http://{addr} (scheduler: {} schedule(s))",
        schedule_count
    );
    let app = router(service);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| BmsError::Io(std::io::Error::other(e)))?;
    Ok(())
}
