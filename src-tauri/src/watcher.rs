//! File watcher + parse pipeline, ported from src/file-watcher.js
//! with these optimizations:
//!  - notify crate (ReadDirectoryChangesW on Windows) instead of chokidar polling
//!  - SHA-256 hash of the snapshot: if the save content did not change, skip
//!    parsing entirely (no dotnet spawn, no sprite resolution, no SSE)
//!  - resolved team diff: only send SSE / renderer update when it changes
//!  - last team persisted to userData/cache/team-<id>.json for instant overlay
//!    on startup
//!  - style is read live from watch_configs (fix for style revert bug)

use crate::logger::Logger;
use crate::paths::Paths;
use crate::pkhex::PkHexSidecar;
use crate::save_parser;
use crate::sprites::{ResolveOptions, SpritesEngine};
use crate::sse::SseHub;
use notify::{RecursiveMode, Watcher as NotifyWatcher};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub trait TeamSink: Send + Sync {
    fn team_updated(&self, project_id: &str, team: Vec<Value>, error: Option<String>);
}

pub struct NoopSink;
impl TeamSink for NoopSink {
    fn team_updated(&self, _project_id: &str, _team: Vec<Value>, _error: Option<String>) {}
}

#[derive(Clone, Debug)]
pub struct WatchConfig {
    pub save_path: String,
    pub resolved_save_path: PathBuf,
    pub game_info: Value,
    pub sprite_style: String,
    pub sprite_style_path: String,
    pub sprites_root: PathBuf,
}

pub struct FileWatcher {
    pub paths: Paths,
    pub logger: Arc<Logger>,
    pub sprites: Arc<SpritesEngine>,
    pub pkhex: Arc<PkHexSidecar>,
    pub sse: Arc<SseHub>,
    pub sink: Arc<dyn TeamSink>,
    project_data: Mutex<HashMap<String, Vec<Value>>>,
    watch_configs: Mutex<HashMap<String, WatchConfig>>,
    placeholder_configs: Mutex<HashMap<String, bool>>,
    working_parsers: Mutex<HashMap<String, String>>,
    retry_counts: Mutex<HashMap<String, u32>>,
    stopped: Mutex<HashSet<String>>,
    generations: Mutex<HashMap<String, u64>>,
    watchers: Mutex<HashMap<String, notify::RecommendedWatcher>>,
    last_hash: Mutex<HashMap<String, [u8; 32]>>,
    last_sent: Mutex<HashMap<String, String>>,
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&out);
    hash
}

fn map_pkhex_team(pokemon: &[Value]) -> Vec<Value> {
    pokemon
        .iter()
        .map(|pk| {
            let get = |key: &str| pk.get(key).cloned().unwrap_or(Value::Null);
            json!({
                "speciesId": get("speciesId"),
                "nickname": pk.get("nickname").and_then(|v| v.as_str()).unwrap_or(""),
                "isShiny": pk.get("isShiny").and_then(|v| v.as_bool()).unwrap_or(false),
                "isNicknamed": false,
                "level": get("level"),
                "form": pk.get("form").map(|v| if v.is_null() { json!(0) } else { v.clone() }).unwrap_or(json!(0)),
                "gender": get("gender"),
                "heldItem": get("heldItem"),
                "ability": get("ability"),
                "nature": get("nature"),
                "pid": get("pid"),
                "tid": get("tid"),
                "sid": get("sid"),
                "currentHp": get("currentHp"),
                "maxHp": get("maxHp"),
                "move1": get("move1"),
                "move2": get("move2"),
                "move3": get("move3"),
                "move4": get("move4"),
                "otName": pk.get("otName").and_then(|v| v.as_str()).unwrap_or(""),
            })
        })
        .collect()
}

impl FileWatcher {
    pub fn new(
        paths: Paths,
        logger: Arc<Logger>,
        sprites: Arc<SpritesEngine>,
        pkhex: Arc<PkHexSidecar>,
        sse: Arc<SseHub>,
        sink: Arc<dyn TeamSink>,
    ) -> Self {
        FileWatcher {
            paths,
            logger,
            sprites,
            pkhex,
            sse,
            sink,
            project_data: Mutex::new(HashMap::new()),
            watch_configs: Mutex::new(HashMap::new()),
            placeholder_configs: Mutex::new(HashMap::new()),
            working_parsers: Mutex::new(HashMap::new()),
            retry_counts: Mutex::new(HashMap::new()),
            stopped: Mutex::new(HashSet::new()),
            generations: Mutex::new(HashMap::new()),
            watchers: Mutex::new(HashMap::new()),
            last_hash: Mutex::new(HashMap::new()),
            last_sent: Mutex::new(HashMap::new()),
        }
    }

    pub fn update_placeholder_config(&self, project_id: &str, use_placeholder: bool) {
        self.placeholder_configs
            .lock()
            .unwrap()
            .insert(project_id.to_string(), use_placeholder);
    }

    fn is_active(&self, project_id: &str, gen: u64) -> bool {
        if self.stopped.lock().unwrap().contains(project_id) {
            return false;
        }
        self.generations.lock().unwrap().get(project_id).copied() == Some(gen)
    }

    fn bump_generation(&self, project_id: &str) -> u64 {
        let mut g = self.generations.lock().unwrap();
        let entry = g.entry(project_id.to_string()).or_insert(0);
        *entry += 1;
        *entry
    }

    /// Resolves a directory save path (Citra etc) to the actual file, like file-watcher.js
    fn resolve_save_path(&self, save_path: &str) -> Option<String> {
        let path = Path::new(save_path);
        if !path.exists() {
            return None;
        }
        if path.is_dir() {
            let main_file = path.join("main");
            if main_file.exists() {
                self.logger.infof_log("Watcher", &format!("Found Citra save: {}", main_file.display()));
                return Some(main_file.to_string_lossy().to_string());
            }
            let exts = [".sav", ".dsv", ".sa1", ".sa2", ".sa3", ".ss1", ".ss2", ".ss3", ".ss4", ".ss5", ".bin"];
            for ext in exts {
                let candidate = path.join(format!("main{}", ext));
                if candidate.exists() {
                    return Some(candidate.to_string_lossy().to_string());
                }
            }
            if let Ok(rd) = fs::read_dir(path) {
                for e in rd.flatten() {
                    if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                        let p = e.path();
                        self.logger.infof_log("Watcher", &format!("Using first file in directory: {}", p.display()));
                        return Some(p.to_string_lossy().to_string());
                    }
                }
            }
            return Some(save_path.to_string());
        }
        Some(save_path.to_string())
    }

    pub fn start_watching(
        self: &Arc<Self>,
        project_id: &str,
        save_path: &str,
        game_info: &Value,
        sprite_style: &str,
        sprite_style_path: &str,
        sprites_root: &Path,
    ) {
        self.logger.info("Watcher", &format!("startWatching for project {}", project_id));
        self.logger.info("Watcher", &format!("  savePath: {}", save_path));

        let prev_cfg = self.watch_configs.lock().unwrap().get(project_id).cloned();
        self.stop_internal(project_id, false);

        let prev_game = prev_cfg.as_ref().map(|c| &c.game_info);
        let config_changed = prev_cfg.is_none()
            || prev_cfg.as_ref().map(|c| c.save_path.clone()).unwrap_or_default() != save_path
            || prev_game.and_then(|g| g.get("version")).map(|v| v.to_string()).unwrap_or_default()
                != game_info.get("version").map(|v| v.to_string()).unwrap_or_default()
            || prev_game.and_then(|g| g.get("id")).map(|v| v.to_string()).unwrap_or_default()
                != game_info.get("id").map(|v| v.to_string()).unwrap_or_default();
        if config_changed {
            self.working_parsers.lock().unwrap().remove(project_id);
        }

        if save_path.is_empty() || !Path::new(save_path).exists() {
            self.logger.error("Watcher", &format!("Save file NOT found: {}", save_path));
            return;
        }
        let resolved = match self.resolve_save_path(save_path) {
            Some(r) => r,
            None => {
                self.logger.error("Watcher", &format!("Save file NOT found: {}", save_path));
                return;
            }
        };
        let resolved_path = PathBuf::from(&resolved);
        let size = fs::metadata(&resolved_path).map(|m| m.len()).unwrap_or(0);
        self.logger.info("Watcher", &format!("Save file exists: {} ({} bytes)", resolved, size));
        self.logger.info("Watcher", &format!("gameInfo: {}", game_info));

        let watch_dir = resolved_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let target_file = resolved_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        self.logger
            .info("Watcher", &format!("Watching directory: {} (filtering for: {})", watch_dir.display(), target_file));

        let generation = self.bump_generation(project_id);
        self.stopped.lock().unwrap().remove(project_id);

        let cfg = WatchConfig {
            save_path: save_path.to_string(),
            resolved_save_path: resolved_path.clone(),
            game_info: game_info.clone(),
            sprite_style: sprite_style.to_string(),
            sprite_style_path: sprite_style_path.to_string(),
            sprites_root: sprites_root.to_path_buf(),
        };
        self.watch_configs.lock().unwrap().insert(project_id.to_string(), cfg);

        // Instant team from cache (if any) so the overlay shows something before the first parse
        if !self.project_data.lock().unwrap().contains_key(project_id) {
            if let Some(team) = self.load_team_cache(project_id) {
                if !team.is_empty() {
                    self.last_sent
                        .lock()
                        .unwrap()
                        .insert(project_id.to_string(), serde_json::to_string(&team).unwrap_or_default());
                    self.project_data.lock().unwrap().insert(project_id.to_string(), team);
                }
            }
        }

        let this = Arc::clone(self);
        let pid = project_id.to_string();
        tauri::async_runtime::spawn(async move {
            this.watch_loop(pid, generation, watch_dir, target_file).await;
        });
    }

    async fn watch_loop(self: Arc<Self>, project_id: String, generation: u64, watch_dir: PathBuf, target_file: String) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<PathBuf>();
        let event_tx = tx.clone();
        let logger = self.logger.clone();
        let pid_log = project_id.clone();
        let watcher_res = notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| match res {
            Ok(ev) => {
                for p in ev.paths {
                    let _ = event_tx.send(p);
                }
            }
            Err(e) => logger.error("Watcher", &format!("Notify error for project {}: {}", pid_log, e)),
        });
        let mut watcher = match watcher_res {
            Ok(w) => w,
            Err(e) => {
                self.logger.error("Watcher", &format!("Failed to create watcher for {}: {}", project_id, e));
                return;
            }
        };
        if let Err(e) = watcher.watch(&watch_dir, RecursiveMode::NonRecursive) {
            self.logger.error("Watcher", &format!("Failed to watch {}: {}", watch_dir.display(), e));
            return;
        }
        self.watchers.lock().unwrap().insert(project_id.clone(), watcher);

        self.logger
            .info("Watcher", &format!("Scheduling initial parse for project {} (2s delay)...", project_id));
        let mut deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let far_future = Duration::from_secs(60 * 60 * 24 * 365);

        loop {
            if !self.is_active(&project_id, generation) {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => {
                    if !self.is_active(&project_id, generation) { break; }
                    self.clone().do_parse(project_id.clone(), generation).await;
                    deadline = tokio::time::Instant::now() + far_future;
                }
                ev = rx.recv() => {
                    match ev {
                        Some(path) => {
                            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                            if name == target_file {
                                self.logger.info("Watcher", &format!("File event for target file: {}", path.display()));
                                deadline = tokio::time::Instant::now() + Duration::from_millis(1000);
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    }

    fn snapshot_save(&self, project_id: &str, resolved: &Path) -> Option<PathBuf> {
        let tmp_dir = std::env::temp_dir().join("nuzlocke-saves");
        let _ = fs::create_dir_all(&tmp_dir);
        let ts = chrono::Utc::now().timestamp_millis();
        let tmp_path = tmp_dir.join(format!("{}-{}.sav", project_id, ts));
        match fs::copy(resolved, &tmp_path) {
            Ok(_) => Some(tmp_path),
            Err(e) => {
                self.logger.error("Watcher", &format!("Failed to snapshot save file: {}", e));
                None
            }
        }
    }

    fn cleanup_snapshot(tmp_path: &Path) {
        let _ = fs::remove_file(tmp_path);
    }

    fn schedule_retry(self: &Arc<Self>, project_id: String, generation: u64, delay: Duration) {
        let this = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            if this.is_active(&project_id, generation) {
                this.do_parse(project_id, generation).await;
            }
        });
    }

    fn team_cache_path(&self, project_id: &str) -> PathBuf {
        self.paths.cache_dir.join(format!("team-{}.json", project_id))
    }

    fn load_team_cache(&self, project_id: &str) -> Option<Vec<Value>> {
        let content = fs::read_to_string(self.team_cache_path(project_id)).ok()?;
        serde_json::from_str::<Vec<Value>>(&content).ok()
    }

    fn save_team_cache(&self, project_id: &str, team: &[Value]) {
        let _ = fs::create_dir_all(&self.paths.cache_dir);
        if let Ok(s) = serde_json::to_string(team) {
            let _ = fs::write(self.team_cache_path(project_id), s);
        }
    }

    async fn do_parse(self: Arc<Self>, project_id: String, generation: u64) {
        if !self.is_active(&project_id, generation) {
            return;
        }
        let cfg = match self.watch_configs.lock().unwrap().get(&project_id).cloned() {
            Some(c) => c,
            None => return,
        };
        let resolved = cfg.resolved_save_path.clone();
        if !resolved.exists() {
            self.logger
                .warn("Watcher", "Save file temporarily missing (emulator save in progress?), will retry...");
            self.schedule_retry(project_id, generation, Duration::from_secs(1));
            return;
        }
        let original_size = fs::metadata(&resolved).map(|m| m.len()).unwrap_or(0);
        if original_size == 0 {
            self.logger.warn("Watcher", "Save file is 0 bytes (emulator mid-write?), will retry...");
            self.schedule_retry(project_id, generation, Duration::from_secs(1));
            return;
        }
        let tmp_path = match self.snapshot_save(&project_id, &resolved) {
            Some(p) => p,
            None => {
                self.logger.warn("Watcher", "Snapshot failed, will retry...");
                self.schedule_retry(project_id, generation, Duration::from_secs(1));
                return;
            }
        };
        let snap_bytes = match fs::read(&tmp_path) {
            Ok(b) => b,
            Err(e) => {
                self.logger.error("Watcher", &format!("Failed to read snapshot: {}", e));
                Self::cleanup_snapshot(&tmp_path);
                return;
            }
        };
        let size = snap_bytes.len();
        self.logger.info("Watcher", &format!("Snapshot created: {} ({} bytes)", tmp_path.display(), size));

        let hash = sha256(&snap_bytes);
        let prev_hash = self.last_hash.lock().unwrap().get(&project_id).copied();
        let has_team = self
            .project_data
            .lock()
            .unwrap()
            .get(&project_id)
            .map(|t| !t.is_empty())
            .unwrap_or(false);
        if prev_hash == Some(hash) && has_team {
            self.logger
                .info("Watcher", &format!("Save unchanged (hash) for project {} - skipping parse", project_id));
            Self::cleanup_snapshot(&tmp_path);
            return;
        }

        let game_info = cfg.game_info.clone();
        let generation_num = game_info.get("generation").and_then(|v| v.as_i64()).unwrap_or(0);
        let is_fangame = game_info.get("fangame").and_then(|v| v.as_bool()).unwrap_or(false);
        let resolved_str = resolved.to_string_lossy().to_string();
        let tmp_str = tmp_path.to_string_lossy().to_string();

        self.logger.info(
            "Watcher",
            &format!(
                "Parsing save for project {} (gen={}, PKHeX=true, resolvedPath={}, size={})",
                project_id, generation_num, resolved_str, size
            ),
        );

        let mut team: Vec<Value> = Vec::new();
        let mut pkhex_error: Option<String> = None;
        let mut pkhex_result: Option<Value> = None;
        let mut native_error: Option<String> = None;
        let mut native_team_length: usize = 0;

        let stored_parser = self.working_parsers.lock().unwrap().get(&project_id).cloned();

        if let Some(parser) = stored_parser {
            self.logger.info(
                "Watcher",
                &format!("Re-detection: using stored parser \"{}\" for project {}", parser, project_id),
            );
            if parser == "pkhex" {
                match self.pkhex.parse(&tmp_str).await {
                    Ok(res) => {
                        let party_count = res.get("partyCount").and_then(|v| v.as_i64()).unwrap_or(0);
                        let mons = res.get("pokemon").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                        self.logger.info(
                            "Watcher",
                            &format!("[PKHeX] Re-detection result: partyCount={}, pokemon={}", party_count, mons.len()),
                        );
                        self.logger.log_pkhex_result(&resolved_str, size, &game_info, Some(&res), None);
                        team = map_pkhex_team(&mons);
                    }
                    Err(e) => {
                        self.logger.error("Watcher", &format!("[PKHeX] Re-detection FAILED: {}. Keeping last team.", e));
                        self.logger.log_pkhex_result(&resolved_str, size, &game_info, None, Some(&e));
                        Self::cleanup_snapshot(&tmp_path);
                        return;
                    }
                }
            } else if parser == "native" {
                match save_parser::parse_catching(&snap_bytes, &game_info, &self.logger) {
                    Ok(native_team) => {
                        self.logger
                            .info("Watcher", &format!("[Native] Re-detection found {} Pokemon", native_team.len()));
                        self.logger.log_native_parser_result(&resolved_str, size, &game_info, native_team.len(), None);
                        team = native_team;
                    }
                    Err(e) => {
                        self.logger.error("Watcher", &format!("[Native] Re-detection FAILED: {}. Keeping last team.", e));
                        self.logger.log_native_parser_result(&resolved_str, size, &game_info, 0, Some(&e));
                        Self::cleanup_snapshot(&tmp_path);
                        return;
                    }
                }
            }
        } else {
            // === FIRST DETECTION ===
            if is_fangame {
                let game_id = game_info.get("id").and_then(|v| v.as_str()).unwrap_or("");
                self.logger
                    .info("Watcher", &format!("Fangame detected ({}), using native parser directly", game_id));
                match save_parser::parse_catching(&snap_bytes, &game_info, &self.logger) {
                    Ok(native_team) => {
                        native_team_length = native_team.len();
                        if !native_team.is_empty() {
                            self.logger
                                .info("Watcher", &format!("[Native] Found {} Pokemon for {}", native_team.len(), game_id));
                            self.logger
                                .log_native_parser_result(&resolved_str, size, &game_info, native_team.len(), None);
                            team = native_team;
                        } else {
                            self.logger.warn("Watcher", "[Native] Returned empty team for fangame");
                            self.logger.log_native_parser_result(&resolved_str, size, &game_info, 0, None);
                        }
                    }
                    Err(e) => {
                        native_error = Some(e.clone());
                        self.logger.error("Watcher", &format!("[Native] Failed for fangame ({}): {}", game_id, e));
                        self.logger.log_native_parser_result(&resolved_str, size, &game_info, 0, Some(&e));
                    }
                }
            } else {
                self.logger
                    .info("Watcher", &format!("[PKHeX] First detection, calling parse on: {}", tmp_str));
                match self.pkhex.parse(&tmp_str).await {
                    Ok(res) => {
                        let party_count = res.get("partyCount").and_then(|v| v.as_i64()).unwrap_or(0);
                        let mons = res.get("pokemon").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                        let g = res.get("game").and_then(|v| v.as_str()).unwrap_or("?");
                        let gen = res.get("generation").and_then(|v| v.as_i64()).unwrap_or(0);
                        self.logger.info(
                            "Watcher",
                            &format!("[PKHeX] Result: game={}, gen={}, partyCount={}, pokemon={}", g, gen, party_count, mons.len()),
                        );
                        self.logger.log_pkhex_result(&resolved_str, size, &game_info, Some(&res), None);
                        team = map_pkhex_team(&mons);
                        pkhex_result = Some(res);
                    }
                    Err(e) => {
                        pkhex_error = Some(e.clone());
                        self.logger.error("Watcher", &format!("[PKHeX] Failed for {}: {}", resolved_str, e));
                        self.logger.log_pkhex_result(&resolved_str, size, &game_info, None, Some(&e));
                    }
                }

                if team.is_empty() && pkhex_error.is_some() {
                    let err_msg = pkhex_error.clone().unwrap_or_default();
                    self.logger
                        .info("Watcher", &format!("PKHeX failed ({}), trying native parser as fallback", err_msg));
                    match save_parser::parse_catching(&snap_bytes, &game_info, &self.logger) {
                        Ok(native_team) => {
                            native_team_length = native_team.len();
                            if !native_team.is_empty() {
                                self.logger
                                    .info("Watcher", &format!("Native parser found {} Pokemon (fallback)", native_team.len()));
                                self.logger
                                    .log_native_parser_result(&resolved_str, size, &game_info, native_team.len(), None);
                                team = native_team;
                            } else {
                                self.logger.warn("Watcher", "Native parser also returned empty");
                                self.logger.log_native_parser_result(&resolved_str, size, &game_info, 0, None);
                            }
                        }
                        Err(e) => {
                            self.logger.error("Watcher", &format!("Native parser fallback failed: {}", e));
                            self.logger.log_native_parser_result(&resolved_str, size, &game_info, 0, Some(&e));
                        }
                    }
                }
            }

            if !team.is_empty() {
                if pkhex_error.is_none() && pkhex_result.is_some() {
                    self.working_parsers.lock().unwrap().insert(project_id.clone(), "pkhex".to_string());
                    self.logger
                        .info("Watcher", &format!("Stored working parser: pkhex for project {}", project_id));
                } else if native_team_length > 0 {
                    self.working_parsers.lock().unwrap().insert(project_id.clone(), "native".to_string());
                    self.logger
                        .info("Watcher", &format!("Stored working parser: native for project {}", project_id));
                }
            }
        }

        let parse_error = if team.is_empty() {
            Some(
                pkhex_error
                    .clone()
                    .or(native_error.clone())
                    .unwrap_or_else(|| "No Pokemon found".to_string()),
            )
        } else {
            None
        };
        self.logger
            .log_save_parse(&resolved_str, size, &game_info, Some(&team), parse_error.as_deref());
        self.logger
            .info("Watcher", &format!("Parsed {} Pokemon for project {}", team.len(), project_id));

        if team.is_empty() {
            self.logger.warn("Watcher", "NO POKEMON FOUND in save file");
            let retries = self.retry_counts.lock().unwrap().get(&project_id).copied().unwrap_or(0);
            if retries < 2 {
                self.retry_counts.lock().unwrap().insert(project_id.clone(), retries + 1);
                self.logger
                    .warn("Watcher", &format!("Empty team, retry {}/2 in 2s...", retries + 1));
                Self::cleanup_snapshot(&tmp_path);
                self.schedule_retry(project_id, generation, Duration::from_secs(2));
                return;
            }
            self.retry_counts.lock().unwrap().remove(&project_id);
        } else {
            self.retry_counts.lock().unwrap().remove(&project_id);
        }

        // Resolve sprites using the LIVE style config (never a stale closure)
        let live_cfg = self
            .watch_configs
            .lock()
            .unwrap()
            .get(&project_id)
            .cloned()
            .unwrap_or(cfg);
        let style_id = if live_cfg.sprite_style.is_empty() {
            None
        } else {
            Some(live_cfg.sprite_style.clone())
        };
        let mut resolved_team: Vec<Value> = Vec::new();
        for pokemon in &team {
            let species = pokemon.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0);
            if species == 0 {
                continue;
            }
            let opts = ResolveOptions {
                form: ResolveOptions::form_from_value(pokemon.get("form")),
                shiny: pokemon.get("isShiny").and_then(|v| v.as_bool()).unwrap_or(false),
                gender: None,
                style_id: style_id.clone(),
            };
            let sprite_url = self
                .sprites
                .resolve(Some(&live_cfg.sprite_style_path), species, &opts);
            let mut p = pokemon.clone();
            if let Some(obj) = p.as_object_mut() {
                obj.insert(
                    "spriteUrl".to_string(),
                    match sprite_url {
                        Some(u) => Value::String(u),
                        None => Value::Null,
                    },
                );
            }
            resolved_team.push(p);
        }

        let use_placeholder = self
            .placeholder_configs
            .lock()
            .unwrap()
            .get(&project_id)
            .copied()
            .unwrap_or(false);
        if use_placeholder && resolved_team.len() < 6 {
            let ph_url = self.sprites.resolve(
                Some(&live_cfg.sprite_style_path),
                0,
                &ResolveOptions {
                    form: None,
                    shiny: false,
                    gender: None,
                    style_id: style_id.clone(),
                },
            );
            if let Some(u) = ph_url {
                while resolved_team.len() < 6 {
                    resolved_team.push(json!({
                        "speciesId": 0,
                        "nickname": "",
                        "isShiny": false,
                        "level": 0,
                        "form": 0,
                        "isPlaceholder": true,
                        "spriteUrl": u,
                    }));
                }
            }
        }

        self.logger.info(
            "Watcher",
            &format!(
                "Resolved team: {}",
                resolved_team
                    .iter()
                    .map(|p| format!(
                        "{}({})",
                        p.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0),
                        p.get("nickname").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("?")
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );

        if !self.is_active(&project_id, generation) {
            Self::cleanup_snapshot(&tmp_path);
            return;
        }
        self.publish_team(&project_id, resolved_team, Some(hash), false);
        Self::cleanup_snapshot(&tmp_path);
    }

    fn publish_team(&self, project_id: &str, team: Vec<Value>, hash: Option<[u8; 32]>, force: bool) {
        let team_json = serde_json::to_string(&team).unwrap_or_else(|_| "[]".to_string());
        if !force {
            let last = self.last_sent.lock().unwrap().get(project_id).cloned();
            if last.as_deref() == Some(team_json.as_str()) {
                if let Some(h) = hash {
                    self.last_hash.lock().unwrap().insert(project_id.to_string(), h);
                }
                return;
            }
        }
        self.project_data.lock().unwrap().insert(project_id.to_string(), team.clone());
        self.last_sent.lock().unwrap().insert(project_id.to_string(), team_json.clone());
        if let Some(h) = hash {
            self.last_hash.lock().unwrap().insert(project_id.to_string(), h);
        }
        self.save_team_cache(project_id, &team);
        let clients = self.sse.subscriber_count(project_id);
        self.logger
            .info("Watcher", &format!("Sending SSE to {} clients for project {}", clients, project_id));
        self.sse.send_team_json(project_id, &team_json);
        self.sink.team_updated(project_id, team, None);
    }

    pub fn update_style(&self, project_id: &str, sprite_style: &str, sprite_style_path: &str, sprites_root: &Path) {
        let cfg = {
            let mut map = self.watch_configs.lock().unwrap();
            match map.get(project_id).cloned() {
                Some(c) => {
                    let mut c2 = c;
                    c2.sprite_style = sprite_style.to_string();
                    c2.sprite_style_path = sprite_style_path.to_string();
                    if !sprites_root.as_os_str().is_empty() {
                        c2.sprites_root = sprites_root.to_path_buf();
                    }
                    map.insert(project_id.to_string(), c2.clone());
                    c2
                }
                None => return,
            }
        };
        self.logger.info(
            "Watcher",
            &format!("updateStyle for {}: style={} path={}", project_id, sprite_style, sprite_style_path),
        );
        let cached = match self.project_data.lock().unwrap().get(project_id).cloned() {
            Some(c) if !c.is_empty() => c,
            _ => return,
        };
        let style_id = if cfg.sprite_style.is_empty() {
            None
        } else {
            Some(cfg.sprite_style.clone())
        };
        let reresolved: Vec<Value> = cached
            .iter()
            .map(|p| {
                if p.get("isPlaceholder").and_then(|v| v.as_bool()).unwrap_or(false)
                    || p.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0) == 0
                {
                    let ph_url = self.sprites.resolve(
                        Some(&cfg.sprite_style_path),
                        0,
                        &ResolveOptions {
                            form: None,
                            shiny: false,
                            gender: None,
                            style_id: style_id.clone(),
                        },
                    );
                    let mut np = p.clone();
                    if let Some(obj) = np.as_object_mut() {
                        if let Some(u) = ph_url {
                            obj.insert("spriteUrl".to_string(), Value::String(u));
                        }
                    }
                    return np;
                }
                let species = p.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0);
                let opts = ResolveOptions {
                    form: ResolveOptions::form_from_value(p.get("form")),
                    shiny: p.get("isShiny").and_then(|v| v.as_bool()).unwrap_or(false),
                    gender: None,
                    style_id: style_id.clone(),
                };
                let sprite_url = self.sprites.resolve(Some(&cfg.sprite_style_path), species, &opts);
                let mut np = p.clone();
                if let Some(obj) = np.as_object_mut() {
                    if let Some(u) = sprite_url {
                        obj.insert("spriteUrl".to_string(), Value::String(u));
                    }
                }
                np
            })
            .collect();
        self.logger
            .info("Watcher", &format!("Style change: notifying renderer for project {}", project_id));
        self.publish_team(project_id, reresolved, None, true);
    }

    pub fn update_placeholder(&self, project_id: &str, use_placeholder: bool) {
        let cfg = self.watch_configs.lock().unwrap().get(project_id).cloned();
        let cached = match self.project_data.lock().unwrap().get(project_id).cloned() {
            Some(c) if !c.is_empty() => c,
            _ => return,
        };
        self.logger.info(
            "Watcher",
            &format!("updatePlaceholder for {}: usePlaceholder={} cachedLen={}", project_id, use_placeholder, cached.len()),
        );
        let real: Vec<Value> = cached
            .into_iter()
            .filter(|p| {
                !p.get("isPlaceholder").and_then(|v| v.as_bool()).unwrap_or(false)
                    && p.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0) != 0
            })
            .collect();
        let mut team = real;
        if use_placeholder && team.len() < 6 {
            if let Some(cfg) = &cfg {
                let style_id = if cfg.sprite_style.is_empty() {
                    None
                } else {
                    Some(cfg.sprite_style.clone())
                };
                let ph_url = self.sprites.resolve(
                    Some(&cfg.sprite_style_path),
                    0,
                    &ResolveOptions {
                        form: None,
                        shiny: false,
                        gender: None,
                        style_id,
                    },
                );
                if let Some(u) = ph_url {
                    while team.len() < 6 {
                        team.push(json!({
                            "speciesId": 0,
                            "nickname": "",
                            "isShiny": false,
                            "level": 0,
                            "form": 0,
                            "isPlaceholder": true,
                            "spriteUrl": u,
                        }));
                    }
                }
            }
        }
        self.publish_team(project_id, team, None, true);
    }

    pub fn stop_watching(&self, project_id: &str) {
        self.stop_internal(project_id, true);
    }

    fn stop_internal(&self, project_id: &str, delete_data: bool) {
        self.stopped.lock().unwrap().insert(project_id.to_string());
        self.bump_generation(project_id);
        self.retry_counts.lock().unwrap().remove(project_id);
        let watcher = self.watchers.lock().unwrap().remove(project_id);
        if watcher.is_some() {
            self.logger.info("Watcher", &format!("Stopping watcher for project {}", project_id));
        }
        self.watch_configs.lock().unwrap().remove(project_id);
        if delete_data {
            self.project_data.lock().unwrap().remove(project_id);
            self.last_hash.lock().unwrap().remove(project_id);
            self.last_sent.lock().unwrap().remove(project_id);
        }
    }

    pub fn get_cached_team(&self, project_id: &str) -> Vec<Value> {
        let team = self.project_data.lock().unwrap().get(project_id).cloned().unwrap_or_default();
        self.logger
            .debug("Watcher", &format!("getCachedTeam({}): {} Pokemon", project_id, team.len()));
        team
    }
}

// Convenience for log formatting
trait LogExt {
    fn infof_log(&self, category: &str, message: &str);
}
impl LogExt for Logger {
    fn infof_log(&self, category: &str, message: &str) {
        self.info(category, message);
    }
}
