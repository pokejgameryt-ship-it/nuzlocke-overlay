//! Tauri commands: 1:1 replacement for the 53 ipcMain handlers of main.js.

use crate::detect_save;
use crate::downloads;
use crate::fakemon;
use crate::gen::SPECIES_LIST_JSON;
use crate::state::{prefix_team, AppState};
use crate::store::{find_game, games_list, load_config, load_settings, save_config as store_save_config, save_settings as store_save_settings};
use crate::team;
use crate::windows;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

// ==================== Helpers ====================

fn game_info_for_project(project: &Value) -> Value {
    let game_id = project
        .get("game")
        .and_then(|g| g.get("version"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match find_game(game_id) {
        Some(g) => {
            let mut gi = g.clone();
            if let Some(obj) = gi.as_object_mut() {
                obj.insert("version".to_string(), json!(game_id));
            }
            gi
        }
        None => project.get("game").cloned().unwrap_or_else(|| json!({})),
    }
}

/// Starts watching a project (same as startWatching() in main.js).
pub fn start_watching_for_project(st: &Arc<AppState>, project: &Value) {
    let id = project.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let save_path = project.get("savePath").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if id.is_empty() || save_path.is_empty() {
        st.logger.info("Main", "startWatching: ABORTED - no project or no savePath");
        return;
    }
    let game_info = game_info_for_project(project);
    let generation = game_info.get("generation").and_then(|v| v.as_i64()).unwrap_or(0);
    let encrypted = game_info.get("encrypted").map(|v| v.to_string()).unwrap_or_else(|| "undefined".to_string());
    st.logger.info(
        "Main",
        &format!(
            "startWatching: project={} savePath={} game={} gen={} encrypted={}",
            id, save_path, game_info.get("version").map(|v| v.to_string()).unwrap_or_default(), generation, encrypted
        ),
    );
    let sprite_style = project.get("spriteStyle").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let sprite_style_path = project.get("spriteStylePath").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let use_placeholder = project.get("usePlaceholder").and_then(|v| v.as_bool()).unwrap_or(false);
    st.watcher.update_placeholder_config(&id, use_placeholder);
    st.watcher.start_watching(
        &id,
        &save_path,
        &game_info,
        &sprite_style,
        &sprite_style_path,
        &st.paths.sprites_root,
    );
}

// ==================== Basic state ====================

#[tauri::command]
pub fn get_base_dir(state: State<'_, Arc<AppState>>) -> String {
    state.paths.base_dir.to_string_lossy().to_string()
}

#[tauri::command]
pub fn get_dotnet_status(state: State<'_, Arc<AppState>>) -> Value {
    state.pkhex.status()
}

#[tauri::command]
pub fn stop_watching(state: State<'_, Arc<AppState>>, project_id: String) -> bool {
    state.watcher.stop_watching(&project_id);
    true
}

// ==================== Projects ====================

#[tauri::command]
pub fn list_projects(state: State<'_, Arc<AppState>>) -> Vec<Value> {
    state.projects.list_all()
}

#[tauri::command]
pub fn get_project(state: State<'_, Arc<AppState>>, id: String) -> Option<Value> {
    state.projects.get(&id)
}

#[tauri::command]
pub fn create_project(state: State<'_, Arc<AppState>>, data: Value) -> Value {
    let project = state.projects.create(&data);
    let save_path = project.get("savePath").and_then(|v| v.as_str()).unwrap_or("");
    if !save_path.is_empty() {
        let st = state.inner().clone();
        start_watching_for_project(&st, &project);
    }
    project
}

#[tauri::command]
pub fn update_project(state: State<'_, Arc<AppState>>, id: String, data: Value) -> Option<Value> {
    let st = state.inner().clone();
    let data_str = format!(
        "update-project: id={} inputMode={} savePath={} gameVer={} usePlaceholder={} spriteStyle={}",
        id,
        data.get("inputMode").and_then(|v| v.as_str()).unwrap_or(""),
        data.get("savePath").and_then(|v| v.as_str()).unwrap_or("(none)"),
        data.get("game").and_then(|g| g.get("version")).and_then(|v| v.as_str()).unwrap_or("(none)"),
        data.get("usePlaceholder").map(|v| v.to_string()).unwrap_or_else(|| "undefined".to_string()),
        data.get("spriteStyle").and_then(|v| v.as_str()).unwrap_or("(none)"),
    );
    st.logger.info("Main", &data_str);

    let old_project = st.projects.get(&id);
    let updated = st.projects.update(&id, &data)?;

    let field_str = |p: &Value, section: Option<&str>, key: &str| -> String {
        let base = match section {
            Some(s) => p.get(s).unwrap_or(&Value::Null),
            None => p,
        };
        base.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
    };
    let field_bool = |p: &Value, key: &str| -> bool {
        p.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
    };

    let watcher_config_changed = match &old_project {
        None => true,
        Some(old) => {
            field_str(old, None, "savePath") != field_str(&updated, None, "savePath")
                || field_str(old, Some("game"), "version") != field_str(&updated, Some("game"), "version")
                || field_str(old, None, "inputMode") != field_str(&updated, None, "inputMode")
        }
    };
    let style_changed = old_project
        .as_ref()
        .map(|old| {
            field_str(old, None, "spriteStyle") != field_str(&updated, None, "spriteStyle")
                || field_str(old, None, "spriteStylePath") != field_str(&updated, None, "spriteStylePath")
        })
        .unwrap_or(false);
    let placeholder_changed = old_project
        .as_ref()
        .map(|old| field_bool(old, "usePlaceholder") != field_bool(&updated, "usePlaceholder"))
        .unwrap_or(false);

    let input_mode = field_str(&updated, None, "inputMode");
    let save_path = field_str(&updated, None, "savePath");
    let use_placeholder = field_bool(&updated, "usePlaceholder");

    if watcher_config_changed {
        st.watcher.stop_watching(&id);
        if input_mode != "manual" && !save_path.is_empty() {
            st.logger
                .info("Main", &format!("update-project: config CHANGED, restarting watcher for {}", id));
            start_watching_for_project(&st, &updated);
        } else {
            st.logger
                .info("Main", &format!("update-project: NOT starting watcher inputMode={}", input_mode));
            st.watcher.update_placeholder_config(&id, use_placeholder);
        }
    } else {
        st.logger
            .info("Main", &format!("update-project: config UNCHANGED, skipping watcher restart for {}", id));
        st.watcher.update_placeholder_config(&id, use_placeholder);
        if style_changed && input_mode != "manual" {
            st.logger
                .info("Main", &format!("update-project: style CHANGED, re-resolving sprites for {}", id));
            st.watcher.update_style(
                &id,
                &field_str(&updated, None, "spriteStyle"),
                &field_str(&updated, None, "spriteStylePath"),
                &st.paths.sprites_root,
            );
        }
    }
    if placeholder_changed && input_mode != "manual" {
        st.logger.info(
            "Main",
            &format!("update-project: placeholder CHANGED to {}, re-applying for {}", use_placeholder, id),
        );
        st.watcher.update_placeholder(&id, use_placeholder);
    }

    st.sse.send_config_updated(&id, &updated.to_string());
    Some(updated)
}

#[tauri::command]
pub fn delete_project(state: State<'_, Arc<AppState>>, id: String) -> bool {
    state.watcher.stop_watching(&id);
    state.sse.remove_project(&id);
    state.projects.delete(&id)
}

// ==================== Team ====================

#[tauri::command]
pub fn get_team(state: State<'_, Arc<AppState>>, project_id: String) -> Value {
    let st = state.inner().clone();
    let project = st.projects.get(&project_id);
    let is_manual = project
        .as_ref()
        .map(|p| p.get("inputMode").and_then(|v| v.as_str()) == Some("manual"))
        .unwrap_or(false);
    if is_manual {
        return Value::Array(team::manual_team_for_project(&st, project.as_ref().unwrap()));
    }
    let team = st.watcher.get_cached_team(&project_id);
    Value::Array(prefix_team(team, st.overlay_port()))
}

#[tauri::command]
pub fn set_manual_team(state: State<'_, Arc<AppState>>, project_id: String, manual_team: Value) -> Value {
    let st = state.inner().clone();
    let project = match st.projects.get(&project_id) {
        Some(p) => p,
        None => return Value::Null,
    };
    if project.get("inputMode").and_then(|v| v.as_str()) != Some("manual") {
        return Value::Null;
    }
    let raw: Vec<Value> = manual_team.as_array().cloned().unwrap_or_default();
    let team = team::build_manual_team(&st, &project, &raw);
    let prefixed = prefix_team(team, st.overlay_port());
    let team_json = serde_json::to_string(&prefixed).unwrap_or_else(|_| "[]".to_string());
    st.sse.send_team_json(&project_id, &team_json);
    Value::Array(prefixed)
}

// ==================== Species / Fakemon ====================

#[tauri::command]
pub fn get_species_list() -> Value {
    serde_json::from_str::<Value>(SPECIES_LIST_JSON).unwrap_or_else(|_| json!([]))
}

#[tauri::command]
pub fn get_fakemon_list(state: State<'_, Arc<AppState>>) -> Vec<Value> {
    fakemon::load_meta(&state.paths)
}

#[tauri::command]
pub fn get_fakemon_sprite(state: State<'_, Arc<AppState>>, fakemon_id: i64) -> Option<String> {
    let meta = fakemon::load_meta(&state.paths);
    let f = meta
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_i64()) == Some(fakemon_id))?;
    let file = f.get("spriteFile").and_then(|v| v.as_str())?;
    if !state.paths.fakemon_dir.join(file).exists() {
        return None;
    }
    Some(format!("/fakemon/{}", urlencoding::encode(file)))
}

async fn pick_image_file(app: AppHandle) -> Option<PathBuf> {
    let res = tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("Images", &["png", "gif", "jpg", "jpeg", "webp"])
            .blocking_pick_file()
    })
    .await
    .ok()?;
    res.and_then(|fp| fp.into_path().ok())
}

#[tauri::command]
pub async fn import_fakemon(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let src_path = match pick_image_file(app).await {
        Some(p) => p,
        None => return Ok(Value::Null),
    };
    let meta = fakemon::load_meta(&state.paths);
    let next_num = meta.len() + 1;
    let id_label = format!("F{:03}", next_num);
    let ext = src_path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_else(|| ".png".to_string());
    let filename = format!("fakemon_{}{}", next_num, ext);
    fakemon::ensure_dir(&state.paths);
    let dest = state.paths.fakemon_dir.join(&filename);
    fs::copy(&src_path, &dest).map_err(|e| e.to_string())?;
    Ok(json!({
        "filename": filename,
        "idLabel": id_label,
        "nextNum": next_num,
        "spriteUrl": format!("/fakemon/{}", urlencoding::encode(&filename)),
    }))
}

#[tauri::command]
pub fn create_fakemon_entry(
    state: State<'_, Arc<AppState>>,
    filename: String,
    id_label: String,
    next_num: i64,
    name: String,
) -> Value {
    let mut meta = fakemon::load_meta(&state.paths);
    let display_name = if name.is_empty() { id_label.clone() } else { name };
    let entry = json!({
        "id": -2000 - next_num,
        "idLabel": id_label,
        "name": display_name,
        "spriteFile": filename,
    });
    meta.push(entry.clone());
    fakemon::save_meta(&state.paths, &meta);
    entry
}

#[tauri::command]
pub async fn select_fakemon_sprite(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<Option<String>, String> {
    let src_path = match pick_image_file(app).await {
        Some(p) => p,
        None => return Ok(None),
    };
    let ext = src_path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_else(|| ".png".to_string());
    let temp_filename = format!("fakemon_edit_{}{}", chrono::Utc::now().timestamp_millis(), ext);
    fakemon::ensure_dir(&state.paths);
    let dest = state.paths.fakemon_dir.join(&temp_filename);
    fs::copy(&src_path, &dest).map_err(|e| e.to_string())?;
    Ok(Some(temp_filename))
}

#[tauri::command]
pub fn delete_fakemon(state: State<'_, Arc<AppState>>, fakemon_id: i64) -> bool {
    let mut meta = fakemon::load_meta(&state.paths);
    let idx = meta
        .iter()
        .position(|e| e.get("id").and_then(|v| v.as_i64()) == Some(fakemon_id));
    let idx = match idx {
        Some(i) => i,
        None => return false,
    };
    let entry = meta[idx].clone();
    if let Some(file) = entry.get("spriteFile").and_then(|v| v.as_str()) {
        let p = state.paths.fakemon_dir.join(file);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
    meta.remove(idx);
    fakemon::save_meta(&state.paths, &meta);
    true
}

#[tauri::command]
pub fn edit_fakemon(
    state: State<'_, Arc<AppState>>,
    fakemon_id: i64,
    new_name: Option<String>,
    new_sprite_file: Option<String>,
) -> Option<Value> {
    let mut meta = fakemon::load_meta(&state.paths);
    let idx = meta
        .iter()
        .position(|e| e.get("id").and_then(|v| v.as_i64()) == Some(fakemon_id))?;
    let entry = meta.get_mut(idx)?;
    if let Some(name) = new_name {
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("name".to_string(), json!(name));
        }
    }
    if let Some(new_file) = new_sprite_file {
        let old_file = entry.get("spriteFile").and_then(|v| v.as_str()).map(|s| s.to_string());
        if old_file.as_deref() != Some(new_file.as_str()) {
            if let Some(old) = &old_file {
                let old_path = state.paths.fakemon_dir.join(old);
                if old_path.exists() {
                    let _ = fs::remove_file(old_path);
                }
            }
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("spriteFile".to_string(), json!(new_file));
            }
        }
    }
    let result = entry.clone();
    fakemon::save_meta(&state.paths, &meta);
    Some(result)
}

// ==================== Overlay / styles ====================

#[tauri::command]
pub fn get_overlay_url(state: State<'_, Arc<AppState>>, project_id: String) -> String {
    state.overlay_url(&project_id)
}

#[tauri::command]
pub fn get_port(state: State<'_, Arc<AppState>>) -> u16 {
    state.overlay_port()
}

#[tauri::command]
pub fn get_styles(state: State<'_, Arc<AppState>>) -> Value {
    serde_json::to_value(state.sprites.list_styles()).unwrap_or_else(|_| json!([]))
}

#[tauri::command]
pub fn refresh_styles(state: State<'_, Arc<AppState>>) -> Value {
    state.sprites.invalidate();
    serde_json::to_value(state.sprites.list_styles()).unwrap_or_else(|_| json!([]))
}

#[tauri::command]
pub fn resolve_sprite(
    state: State<'_, Arc<AppState>>,
    style_path: Option<String>,
    species_id: i64,
    options: Option<Value>,
) -> Option<String> {
    let opts_val = options.unwrap_or_else(|| json!({}));
    let opts = crate::sprites::ResolveOptions {
        form: crate::sprites::ResolveOptions::form_from_value(opts_val.get("form")),
        shiny: opts_val.get("shiny").and_then(|v| v.as_bool()).unwrap_or(false),
        gender: opts_val
            .get("gender")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
        style_id: opts_val
            .get("styleId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
    };
    state.sprites.resolve(style_path.as_deref(), species_id, &opts)
}

#[tauri::command]
pub fn get_preview_sprite(state: State<'_, Arc<AppState>>, style_path: String) -> Option<String> {
    state.sprites.get_preview_sprite(&style_path)
}

#[tauri::command]
pub fn get_games() -> Vec<Value> {
    games_list()
}

// ==================== Presets ====================

#[tauri::command]
pub fn list_presets(state: State<'_, Arc<AppState>>) -> Vec<Value> {
    state.presets.list_all()
}

#[tauri::command]
pub fn save_preset(state: State<'_, Arc<AppState>>, data: Value) -> Value {
    state.presets.create(&data)
}

#[tauri::command]
pub fn delete_preset(state: State<'_, Arc<AppState>>, preset_id: String) -> bool {
    state.presets.delete(&preset_id)
}

// ==================== Dialogs / detection ====================

#[tauri::command]
pub async fn browse_save_file(app: AppHandle) -> Result<Option<String>, String> {
    let app1 = app.clone();
    let picked = tokio::task::spawn_blocking(move || {
        app1.dialog()
            .file()
            .set_title("Seleccionar save file o carpeta del emulador")
            .blocking_pick_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    if let Some(fp) = picked {
        return Ok(fp.into_path().ok().map(|p| p.to_string_lossy().to_string()));
    }

    // If the user cancelled the file picker, offer picking a folder (emulator save folder)
    let app2 = app.clone();
    let folder = tokio::task::spawn_blocking(move || {
        app2.dialog()
            .file()
            .set_title("Seleccionar carpeta del emulador (opcional)")
            .blocking_pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    let folder = match folder.and_then(|fp| fp.into_path().ok()) {
        Some(f) => f,
        None => return Ok(None),
    };
    if folder.is_dir() {
        let main_file = folder.join("main");
        if main_file.exists() {
            return Ok(Some(main_file.to_string_lossy().to_string()));
        }
        let app3 = app.clone();
        let picked = tokio::task::spawn_blocking(move || {
            app3.dialog()
                .file()
                .set_title("Seleccionar archivo save dentro de la carpeta")
                .set_directory(&folder)
                .blocking_pick_file()
        })
        .await
        .map_err(|e| e.to_string())?;
        if let Some(fp) = picked {
            return Ok(fp.into_path().ok().map(|p| p.to_string_lossy().to_string()));
        }
    }
    Ok(None)
}

#[tauri::command]
pub async fn detect_game(state: State<'_, Arc<AppState>>, save_path: String) -> Result<Option<Value>, String> {
    let st = state.inner().clone();
    let mut file_path = PathBuf::from(&save_path);
    if file_path.exists() && file_path.is_dir() {
        let main_file = file_path.join("main");
        if main_file.exists() {
            file_path = main_file;
        } else if let Ok(rd) = fs::read_dir(&file_path) {
            for e in rd.flatten() {
                if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    file_path = e.path();
                    break;
                }
            }
        }
    }
    let buffer = match fs::read(&file_path) {
        Ok(b) => b,
        Err(e) => {
            st.logger.error("App", &format!("detect-game error: {}", e));
            return Ok(None);
        }
    };
    if let Some(detected) = detect_save::detect(&buffer, &st.logger) {
        return Ok(Some(detected));
    }
    // Fallback: PKHeX for detection
    let fp_str = file_path.to_string_lossy().to_string();
    match st.pkhex.parse(&fp_str).await {
        Ok(result) => {
            if let Some(generation) = result.get("generation").and_then(|v| v.as_i64()) {
                let game = result.get("game").and_then(|v| v.as_str()).unwrap_or("?");
                st.logger.info("App", &format!("PKHeX detected: gen{} {}", generation, game));
                let save_type = match generation {
                    1 => "gen1",
                    2 => "gen2",
                    3 => "gen3",
                    4 => "gen4",
                    5 => "gen5",
                    6 => "gen6",
                    7 => "gen7",
                    8 => "gen8swsh",
                    9 => "gen9",
                    _ => "",
                };
                let save_type = if save_type.is_empty() {
                    format!("gen{}", generation)
                } else {
                    save_type.to_string()
                };
                let version = result
                    .get("version")
                    .and_then(|v| v.as_str())
                    .or_else(|| result.get("game").and_then(|v| v.as_str()))
                    .unwrap_or("auto");
                return Ok(Some(json!({
                    "generation": generation,
                    "saveType": save_type,
                    "version": version,
                    "name": format!("Pokemon Gen {} (PKHeX)", generation),
                })));
            }
            Ok(None)
        }
        Err(e) => {
            st.logger.warn("App", &format!("PKHeX detection fallback failed: {}", e));
            Ok(None)
        }
    }
}

// ==================== External / config / settings ====================

#[tauri::command]
pub fn open_external(app: AppHandle, url: String) -> Value {
    if url.starts_with("https://") {
        let _ = app.opener().open_url(url, None::<&str>);
    }
    Value::Null
}

#[tauri::command]
pub fn get_config(state: State<'_, Arc<AppState>>) -> Value {
    load_config(&state.paths.config_file)
}

#[tauri::command]
pub fn save_config(state: State<'_, Arc<AppState>>, config: Value) -> Value {
    store_save_config(&state.paths.config_file, &config);
    config
}

#[tauri::command]
pub fn get_settings(state: State<'_, Arc<AppState>>) -> Value {
    load_settings(&state.paths.settings_file)
}

#[tauri::command]
pub fn get_version(state: State<'_, Arc<AppState>>) -> String {
    state.version.clone()
}

#[tauri::command]
pub fn save_settings(app: AppHandle, state: State<'_, Arc<AppState>>, new_settings: Value) -> Value {
    store_save_settings(&state.paths.settings_file, &new_settings);
    let _ = app.emit("settings-changed", new_settings.clone());
    new_settings
}

fn get_default_fonts() -> Vec<String> {
    [
        "Arial", "Arial Black", "Calibri", "Cambria", "Candara", "Comic Sans MS",
        "Consolas", "Constantia", "Corbel", "Courier New", "Ebrima", "Franklin Gothic",
        "Futura", "Gabriola", "Georgia", "Haettenschweiler", "Impact", "Ink Free",
        "Leelawadee", "Lucida Console", "Lucida Sans", "Malgun Gothic", "Microsoft JhengHei",
        "Microsoft Sans Serif", "Myanmar Text", "Nirmala UI", "Palatino Linotype",
        "Papyrus", "Perpetua", "Rockwell", "Segoe UI", "SimSun", "Snap ITC",
        "Tahoma", "Times New Roman", "Trebuchet MS", "Verdana", "Viner Hand ITC",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn system_fonts_blocking() -> Vec<String> {
    let tmp_script = std::env::temp_dir().join("nuzlocke-fonts.ps1");
    let ps_script = r#"$raw = @()
foreach ($root in @("HKLM","HKCU")) {
  $regPath = "$root" + ":\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts"
  $item = Get-ItemProperty $regPath -ErrorAction SilentlyContinue
  if ($item) {
    $item.PSObject.Properties | Where-Object { $_.Value -match ".+" -and $_.Name -notmatch "PS" } |
    ForEach-Object { $raw += $_.Name }
  }
}
$clean = $raw | ForEach-Object {
  $s = $_ -replace "\(.*","" -replace ";$","" -replace "^\s+|\s+$",""
  $s -split "\s*&\s*"
} | ForEach-Object { $_ } | Sort-Object -Unique
$clean"#;
    if fs::write(&tmp_script, ps_script).is_err() {
        return get_default_fonts();
    }
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&tmp_script)
        .output();
    let _ = fs::remove_file(&tmp_script);
    let output = match out {
        Ok(o) => o,
        Err(_) => return get_default_fonts(),
    };
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let skip_exact = ["modern", "roman", "script", "symbol", "sans serif collection", "font", "fonts"];
    let mut fonts: Vec<String> = text
        .lines()
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|f| !f.is_empty() && f.chars().count() > 1 && !skip_exact.contains(&f.to_lowercase().as_str()))
        .collect();
    fonts.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    fonts.dedup();
    if fonts.is_empty() {
        get_default_fonts()
    } else {
        fonts
    }
}

#[tauri::command]
pub async fn get_system_fonts(state: State<'_, Arc<AppState>>) -> Result<Vec<String>, String> {
    let st = state.inner().clone();
    {
        let cache = st.fonts_cache.lock().unwrap();
        if let Some(fonts) = cache.as_ref() {
            return Ok(fonts.clone());
        }
    }
    let fonts = tokio::task::spawn_blocking(system_fonts_blocking)
        .await
        .unwrap_or_else(|_| get_default_fonts());
    *st.fonts_cache.lock().unwrap() = Some(fonts.clone());
    Ok(fonts)
}

#[tauri::command]
pub fn open_settings(app: AppHandle) -> Value {
    let _ = windows::show_settings_window(&app);
    Value::Null
}

#[tauri::command]
pub fn update_settings(app: AppHandle, state: State<'_, Arc<AppState>>, new_settings: Value) -> Value {
    store_save_settings(&state.paths.settings_file, &new_settings);
    let _ = app.emit("settings-changed", new_settings.clone());
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.close();
    }
    new_settings
}

// ================== Updates ====================

const GITHUB_REPO: &str = "pokejgameryt-ship-it/nuzlocke-overlay";

fn parse_ver(v: &str) -> Vec<u32> {
    v.split('-')
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0))
        .collect()
}

fn compare_ver(a: &str, b: &str) -> i32 {
    let va = parse_ver(a);
    let vb = parse_ver(b);
    for i in 0..3 {
        let x = *va.get(i).unwrap_or(&0) as i64;
        let y = *vb.get(i).unwrap_or(&0) as i64;
        if x > y {
            return 1;
        }
        if x < y {
            return -1;
        }
    }
    0
}

#[tauri::command]
pub async fn check_for_updates(state: State<'_, Arc<AppState>>, include_betas: Option<bool>) -> Result<Value, String> {
    let st = state.inner().clone();
    let current_version = st.version.clone();
    let client = downloads::http_client();
    let url = format!("https://api.github.com/repos/{}/releases", GITHUB_REPO);
    let releases = match downloads::fetch_json(&client, &url).await {
        Ok(v) => v,
        Err(e) => return Ok(json!({"hasUpdate": false, "hasChangelog": false, "error": e})),
    };
    let all_releases: Vec<Value> = releases
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| !r.get("draft").and_then(|d| d.as_bool()).unwrap_or(false))
        .collect();
    let stable_release = all_releases
        .iter()
        .find(|r| !r.get("prerelease").and_then(|p| p.as_bool()).unwrap_or(false))
        .cloned();
    let beta_release = all_releases
        .iter()
        .find(|r| r.get("prerelease").and_then(|p| p.as_bool()).unwrap_or(false))
        .cloned();
    let settings = load_settings(&st.paths.settings_file);
    let skipped_version = settings.get("skippedVersion").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let last_seen_version = settings.get("lastSeenVersion").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let want_betas = include_betas.unwrap_or(false)
        || settings.get("includeBetas").and_then(|v| v.as_bool()).unwrap_or(false);

    let mut target_release: Option<Value> = None;
    let mut is_prerelease = false;
    if let Some(stable) = &stable_release {
        let stable_ver = stable.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").trim_start_matches('v');
        if compare_ver(stable_ver, &current_version) > 0 {
            target_release = Some(stable.clone());
        }
    }
    if target_release.is_none() && want_betas {
        if let Some(beta) = &beta_release {
            let beta_ver = beta.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").trim_start_matches('v');
            if compare_ver(beta_ver, &current_version) > 0 {
                target_release = Some(beta.clone());
                is_prerelease = true;
            }
        }
    }
    let target = match target_release {
        Some(t) => t,
        None => return Ok(json!({"hasUpdate": false, "hasChangelog": false, "currentVersion": current_version})),
    };
    let latest_version = target
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    let has_update = true;
    let has_changelog = latest_version != last_seen_version;
    let release_notes = target.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let release_url = target
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("https://github.com/{}/releases/latest", GITHUB_REPO));
    Ok(json!({
        "hasUpdate": has_update,
        "currentVersion": current_version,
        "latestVersion": latest_version,
        "isPrerelease": is_prerelease,
        "releaseNotes": release_notes,
        "releaseUrl": release_url,
        "skipped": has_update && skipped_version == latest_version,
        "hasChangelog": has_changelog,
    }))
}

#[tauri::command]
pub fn skip_version(state: State<'_, Arc<AppState>>, version: String) -> bool {
    let mut settings = load_settings(&state.paths.settings_file);
    if let Some(obj) = settings.as_object_mut() {
        obj.insert("skippedVersion".to_string(), json!(version));
    }
    store_save_settings(&state.paths.settings_file, &settings);
    true
}

#[tauri::command]
pub fn dismiss_changelog(state: State<'_, Arc<AppState>>, version: String) -> bool {
    let mut settings = load_settings(&state.paths.settings_file);
    if let Some(obj) = settings.as_object_mut() {
        obj.insert("lastSeenVersion".to_string(), json!(version));
    }
    store_save_settings(&state.paths.settings_file, &settings);
    true
}

#[tauri::command]
pub async fn download_update(app: AppHandle, state: State<'_, Arc<AppState>>, release_url: String) -> Result<Value, String> {
    let st = state.inner().clone();
    let client = downloads::http_client();
    let mut release: Option<Value> = None;
    if release_url.contains("/releases/") {
        if let Some(idx) = release_url.find("/releases/tag/") {
            let tag = &release_url[idx + "/releases/tag/".len()..];
            let url = format!("https://api.github.com/repos/{}/releases/tags/{}", GITHUB_REPO, tag);
            if let Ok(r) = downloads::fetch_json(&client, &url).await {
                release = Some(r);
            }
        }
    }
    if release.is_none() {
        let url = format!("https://api.github.com/repos/{}/releases/latest", GITHUB_REPO);
        release = downloads::fetch_json(&client, &url).await.ok();
    }
    let release = match release {
        Some(r) => r,
        None => return Ok(json!({"success": false, "error": "Release not found"})),
    };
    let assets = release.get("assets").and_then(|a| a.as_array()).cloned().unwrap_or_default();
    let installer = assets.iter().find(|a| {
        let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        name.ends_with(".exe") && name.contains("Setup")
    });
    let installer = match installer {
        Some(i) => i.clone(),
        None => return Ok(json!({"success": false, "error": "Installer not found in release assets"})),
    };
    let download_url = installer.get("browser_download_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let name = installer.get("name").and_then(|v| v.as_str()).unwrap_or("update-setup.exe").to_string();
    let dest_path = std::env::temp_dir().join(&name);

    let _ = app.emit(
        "download-progress",
        json!({"status": "downloading", "message": "Downloading update...", "current": 0, "total": 100}),
    );
    let dl_result = downloads::download_to_file(&client, &download_url, &dest_path).await;
    match dl_result {
        Ok(()) => {
            let _ = app.emit(
                "download-progress",
                json!({"status": "done", "message": "Download complete", "current": 100, "total": 100}),
            );
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let _ = app.opener().open_path(dest_path.to_string_lossy().to_string(), None::<&str>);
            let _ = &st;
            Ok(json!({"success": true, "path": dest_path.to_string_lossy()}))
        }
        Err(e) => {
            let _ = app.emit("download-progress", json!({"status": "error", "message": e}));
            Ok(json!({"success": false, "error": e}))
        }
    }
}

// ==================== Recursos / downloads ====================

#[tauri::command]
pub async fn download_recursos(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let st = state.inner().clone();
    Ok(downloads::run_download(st, Some(app)).await)
}

#[tauri::command]
pub fn get_download_status(state: State<'_, Arc<AppState>>) -> Value {
    state.download.lock().unwrap().clone().unwrap_or(Value::Null)
}

#[tauri::command]
pub fn cancel_download(app: AppHandle, state: State<'_, Arc<AppState>>) -> Value {
    state.download_cancel.store(true, Ordering::SeqCst);
    let mut guard = state.download.lock().unwrap();
    let mut data = guard.clone().unwrap_or_else(|| json!({}));
    if let Some(obj) = data.as_object_mut() {
        obj.insert("status".to_string(), json!("cancelled"));
        obj.insert("message".to_string(), json!("Download cancelled"));
    }
    *guard = Some(data.clone());
    drop(guard);
    let _ = app.emit("download-progress", data);
    json!({"success": true})
}

#[tauri::command]
pub fn has_recursos(state: State<'_, Arc<AppState>>) -> bool {
    downloads::has_recursos(&state)
}

#[tauri::command]
pub async fn check_recursos_status(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    Ok(downloads::check_recursos_status(&state).await)
}

#[tauri::command]
pub fn open_recursos_folder(app: AppHandle, state: State<'_, Arc<AppState>>) -> bool {
    let dir = state.paths.recursos_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = app.opener().open_path(dir.to_string_lossy().to_string(), None::<&str>);
    true
}

// ==================== Logs ====================

#[tauri::command]
pub fn get_log_info(state: State<'_, Arc<AppState>>) -> Value {
    state.logger.get_export_data()
}

#[tauri::command]
pub fn read_log_file(state: State<'_, Arc<AppState>>, filename: String) -> Option<String> {
    state.logger.read_log_content(&filename)
}

#[tauri::command]
pub fn get_recent_errors(state: State<'_, Arc<AppState>>, lines: Option<usize>) -> Vec<Value> {
    state.logger.read_recent_jsonl(lines.unwrap_or(200))
}

#[tauri::command]
pub async fn export_diagnostic_zip(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let st = state.inner().clone();
    let default_name = format!("nuzlocke-diagnostics-{}.zip", chrono::Utc::now().format("%Y-%m-%d"));
    let picked = tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Exportar diagnosticos")
            .set_file_name(&default_name)
            .add_filter("ZIP", &["zip"])
            .blocking_save_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let dest = match picked.and_then(|fp| fp.into_path().ok()) {
        Some(p) => p,
        None => return Ok(Value::Null),
    };

    let data = st.logger.get_export_data();
    let file = fs::File::create(&dest).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    if let Some(meta) = data.get("sessionMeta") {
        if !meta.is_null() {
            zip.start_file("session-info.json", opts).map_err(|e| e.to_string())?;
            let _ = zip.write_all(serde_json::to_string_pretty(meta).unwrap_or_default().as_bytes());
        }
    }
    if let Some(files) = data.get("files").and_then(|f| f.as_array()) {
        for f in files {
            let path = f.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if let Ok(bytes) = fs::read(path) {
                zip.start_file(format!("logs/{}", name), opts).map_err(|e| e.to_string())?;
                let _ = zip.write_all(&bytes);
            }
        }
    }
    let projects = st.projects.list_all();
    zip.start_file("projects.json", opts).map_err(|e| e.to_string())?;
    let _ = zip.write_all(serde_json::to_string_pretty(&projects).unwrap_or_default().as_bytes());
    zip.start_file("config.json", opts).map_err(|e| e.to_string())?;
    let _ = zip.write_all(serde_json::to_string_pretty(&load_config(&st.paths.config_file)).unwrap_or_default().as_bytes());
    zip.start_file("settings.json", opts).map_err(|e| e.to_string())?;
    let _ = zip.write_all(serde_json::to_string_pretty(&load_settings(&st.paths.settings_file)).unwrap_or_default().as_bytes());
    let _ = zip.finish();

    let size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    Ok(json!({"path": dest.to_string_lossy(), "size": size}))
}
