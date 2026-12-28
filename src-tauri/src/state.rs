//! Shared application state.

use crate::logger::Logger;
use crate::paths::Paths;
use crate::pkhex::PkHexSidecar;
use crate::sprites::SpritesEngine;
use crate::sse::SseHub;
use crate::store::{load_config, PresetManager, ProjectManager};
use crate::watcher::{FileWatcher, TeamSink};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use tauri::Emitter;

/// Adds the local overlay server origin to relative sprite URLs (renderer only;
/// OBS overlay uses relative URLs because it is served from the same origin).
pub fn prefix_sprite_url(mut p: Value, port: u16) -> Value {
    if let Some(obj) = p.as_object_mut() {
        if let Some(Value::String(url)) = obj.get("spriteUrl") {
            if !url.starts_with("http://") && !url.starts_with("https://") {
                let full = format!("http://127.0.0.1:{}{}", port, url);
                obj.insert("spriteUrl".to_string(), Value::String(full));
            }
        }
    }
    p
}

pub fn prefix_team(team: Vec<Value>, port: u16) -> Vec<Value> {
    team.into_iter().map(|p| prefix_sprite_url(p, port)).collect()
}

pub struct AppSink {
    pub app_handle: Mutex<Option<tauri::AppHandle>>,
    pub port: Arc<AtomicU16>,
    pub logger: Arc<Logger>,
}

impl TeamSink for AppSink {
    fn team_updated(&self, project_id: &str, team: Vec<Value>, error: Option<String>) {
        let port = self.port.load(Ordering::SeqCst);
        let prefixed = if error.is_some() {
            team
        } else {
            prefix_team(team, port)
        };
        let guard = self.app_handle.lock().unwrap();
        if let Some(app) = guard.as_ref() {
            let payload = json!({
                "projectId": project_id,
                "team": prefixed,
                "error": error,
            });
            let _ = app.emit("team-updated", payload);
        } else {
            self.logger
                .debug("Main", &format!("onTeamChange: SKIPPED send - mainWindow=false (project {})", project_id));
        }
    }
}

pub struct AppState {
    pub paths: Paths,
    pub logger: Arc<Logger>,
    pub projects: ProjectManager,
    pub presets: PresetManager,
    pub sprites: Arc<SpritesEngine>,
    pub pkhex: Arc<PkHexSidecar>,
    pub sse: Arc<SseHub>,
    pub watcher: Arc<FileWatcher>,
    pub port: Arc<AtomicU16>,
    pub version: String,
    pub download: Mutex<Option<Value>>,
    pub download_cancel: Arc<AtomicBool>,
    pub fonts_cache: Mutex<Option<Vec<String>>>,
    pub force_quit: AtomicBool,
    pub app_sink: Arc<AppSink>,
}

impl AppState {
    pub fn new(version: &str) -> Arc<AppState> {
        Self::new_with_paths(Paths::resolve(), version)
    }

    pub fn new_with_paths(paths: Paths, version: &str) -> Arc<AppState> {
        paths.ensure_dirs();
        let logger = Arc::new(Logger::new(paths.logs_dir.clone()));
        logger.init_session(version, &paths.settings_file);
        logger.info("Main", &format!("Rust core starting (Tauri 2) - version {}", version));

        let projects = ProjectManager::new(&paths.user_data);
        let presets = PresetManager::new(&paths.user_data);
        let sprites = Arc::new(SpritesEngine::new(paths.sprites_root.clone(), logger.clone()));
        let pkhex = Arc::new(PkHexSidecar::new(logger.clone(), paths.clone()));
        let sse = Arc::new(SseHub::new());

        let config = load_config(&paths.config_file);
        let initial_port = config.get("port").and_then(|v| v.as_u64()).unwrap_or(19876) as u16;
        let port = Arc::new(AtomicU16::new(initial_port));

        let app_sink = Arc::new(AppSink {
            app_handle: Mutex::new(None),
            port: port.clone(),
            logger: logger.clone(),
        });

        let watcher = Arc::new(FileWatcher::new(
            paths.clone(),
            logger.clone(),
            sprites.clone(),
            pkhex.clone(),
            sse.clone(),
            app_sink.clone(),
        ));

        Arc::new(AppState {
            paths,
            logger,
            projects,
            presets,
            sprites,
            pkhex,
            sse,
            watcher,
            port,
            version: version.to_string(),
            download: Mutex::new(None),
            download_cancel: Arc::new(AtomicBool::new(false)),
            fonts_cache: Mutex::new(None),
            force_quit: AtomicBool::new(false),
            app_sink,
        })
    }

    pub fn overlay_port(&self) -> u16 {
        self.port.load(Ordering::SeqCst)
    }

    pub fn overlay_url(&self, project_id: &str) -> String {
        format!("http://127.0.0.1:{}/overlay/{}", self.overlay_port(), project_id)
    }
}
