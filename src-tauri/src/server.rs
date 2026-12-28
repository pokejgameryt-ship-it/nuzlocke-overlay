//! Overlay HTTP + SSE server (axum), serving the same endpoints as the Express
//! server in main.js: overlay page, /api/projects/:id, /api/team/:projectId,
//! /events/:projectId, /css, /js, /sprites, /fakemon.
//!
//! Overlay assets are embedded in the binary (include_str!) so the packaged app
//! does not depend on external public/ files.

use crate::state::AppState;
use crate::store::{load_config, save_config};
use crate::sse::SseMsg;
use crate::team;
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path as FsPath;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

const OVERLAY_HTML: &str = include_str!("../../public/overlay.html");
const OVERLAY_CSS: &str = include_str!("../../public/css/overlay.css");
const OVERLAY_JS: &str = include_str!("../../public/js/overlay.js");

const CACHE_IMMUTABLE: &str = "public, max-age=31536000, immutable";

fn mime_for(path: &FsPath) -> &'static str {
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .as_str()
    {
        "png" => "image/png",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

async fn overlay_html() -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        OVERLAY_HTML,
    )
        .into_response()
}

async fn overlay_css() -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/css; charset=utf-8")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        OVERLAY_CSS,
    )
        .into_response()
}

async fn overlay_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/javascript; charset=utf-8")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        OVERLAY_JS,
    )
        .into_response()
}

async fn api_project(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match st.projects.get(&id) {
        Some(project) => Json(project).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response(),
    }
}

async fn api_team(State(st): State<Arc<AppState>>, Path(project_id): Path<String>) -> Response {
    let project = st.projects.get(&project_id);
    if let Some(project) = &project {
        if project.get("inputMode").and_then(|v| v.as_str()) == Some("manual") {
            let team = team::manual_team_for_project(&st, project);
            return Json(json!({"team": team})).into_response();
        }
    }
    let team = st.watcher.get_cached_team(&project_id);
    Json(json!({"team": team})).into_response()
}

/// SSE stream: default `data: {"team":[...]}` events and `event: config-updated`.
async fn events(
    State(st): State<Arc<AppState>>,
    Path(project_id): Path<String>,
) -> Sse<impl futures::Stream<Item = Result<Event, Infallible>>> {
    let rx = st.sse.subscribe(&project_id);
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(SseMsg::Team(team_json)) => {
            Some(Ok(Event::default().data(format!("{{\"team\":{}}}", team_json))))
        }
        Ok(SseMsg::ConfigUpdated(cfg_json)) => {
            Some(Ok(Event::default().event("config-updated").data(cfg_json)))
        }
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn serve_static(root: &FsPath, rel: &str) -> Response {
    let rel = rel.trim_start_matches('/').trim_start_matches('\\');
    if rel.is_empty() {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    // Reject path traversal / absolute / drive-letter paths
    if rel.split(|c| c == '/' || c == '\\').any(|seg| seg == ".." || seg.contains(':')) {
        return (StatusCode::FORBIDDEN, "forbidden").into_response();
    }
    let path = root.join(rel);
    if !path.starts_with(root) {
        return (StatusCode::FORBIDDEN, "forbidden").into_response();
    }
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mut res = bytes.into_response();
            res.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime_for(&path)));
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static(CACHE_IMMUTABLE));
            res
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn serve_sprites(State(st): State<Arc<AppState>>, Path(rel): Path<String>) -> Response {
    serve_static(&st.paths.sprites_root, &rel).await
}

async fn serve_fakemon(State(st): State<Arc<AppState>>, Path(rel): Path<String>) -> Response {
    serve_static(&st.paths.fakemon_dir, &rel).await
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(overlay_html))
        .route("/overlay/{project_id}", get(overlay_html))
        .route("/css/overlay.css", get(overlay_css))
        .route("/js/overlay.js", get(overlay_js))
        .route("/api/projects/{id}", get(api_project))
        .route("/api/team/{project_id}", get(api_team))
        .route("/events/{project_id}", get(events))
        .route("/sprites/{*path}", get(serve_sprites))
        .route("/fakemon/{*path}", get(serve_fakemon))
        .with_state(state)
}

/// Binds 127.0.0.1 starting at config.port, incrementing on EADDRINUSE and
/// persisting the new port (same behavior as startOverlayServer in main.js).
pub async fn start_overlay_server(state: Arc<AppState>) {
    let config = load_config(&state.paths.config_file);
    let original_port = config.get("port").and_then(|v| v.as_u64()).unwrap_or(19876) as u16;
    let mut port = original_port;
    let router = build_router(state.clone());

    loop {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                state.port.store(port, Ordering::SeqCst);
                state
                    .logger
                    .info("Server", &format!("Overlay server running on port {}", port));
                if port != original_port {
                    let mut cfg = config.clone();
                    if let Some(obj) = cfg.as_object_mut() {
                        obj.insert("port".to_string(), json!(port));
                    }
                    save_config(&state.paths.config_file, &cfg);
                }
                if let Err(e) = axum::serve(listener, router).await {
                    state.logger.error("Server", &format!("Overlay server error: {}", e));
                }
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                state
                    .logger
                    .warn("Server", &format!("Port {} in use, trying {}", port, port + 1));
                if port == u16::MAX {
                    break;
                }
                port += 1;
            }
            Err(e) => {
                state.logger.error("Server", &format!("Overlay server error: {}", e));
                break;
            }
        }
    }
}
