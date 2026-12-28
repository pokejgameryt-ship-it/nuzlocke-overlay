//! Nuzlocke Overlay - Rust core + Tauri 2 shell.
//! Reuses the existing HTML/CSS/JS UI (app/) and OBS overlay (public/).

pub mod commands;
pub mod detect_save;
pub mod downloads;
pub mod fakemon;
pub mod gen;
pub mod logger;
pub mod paths;
pub mod pkhex;
pub mod save_parser;
pub mod server;
pub mod sprites;
pub mod sse;
pub mod state;
pub mod store;
pub mod swish_crypto;
pub mod team;
pub mod util;
pub mod watcher;
pub mod windows;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager};

fn setup_tray(app: &tauri::App, state: &Arc<state::AppState>) -> Result<(), Box<dyn std::error::Error>> {
    let lang = store::load_settings(&state.paths.settings_file)
        .get("language")
        .and_then(|v| v.as_str())
        .unwrap_or("es")
        .to_string();
    let (open_label, settings_label, quit_label) = if lang == "es" {
        ("Abrir", "Configuracion", "Salir")
    } else {
        ("Open", "Settings", "Quit")
    };

    let open_item = MenuItem::with_id(app, "open", open_label, true, None::<&str>)?;
    let settings_item = MenuItem::with_id(app, "settings", settings_label, true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", quit_label, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &settings_item, &quit_item])?;

    let icon = Image::from_bytes(include_bytes!("../../logo.png"))?;

    TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip("Nuzlocke Overlay")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => windows::show_main_window(app),
            "settings" => {
                let _ = windows::show_settings_window(app);
            }
            "quit" => {
                let st = app.state::<Arc<state::AppState>>();
                st.force_quit.store(true, Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                windows::show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// Copies projects/presets from BASE_DIR to userData if they are different dirs
/// (same as migrateFromBaseDir() in main.js).
fn migrate_from_base_dir(paths: &paths::Paths) {
    if paths.base_dir == paths.user_data {
        return;
    }
    for (old_dir, new_dir) in [
        (paths.base_dir.join("projects"), paths.user_data.join("projects")),
        (paths.base_dir.join("presets"), paths.user_data.join("presets")),
    ] {
        if !old_dir.exists() {
            continue;
        }
        let _ = std::fs::create_dir_all(&new_dir);
        if let Ok(rd) = std::fs::read_dir(&old_dir) {
            for e in rd.flatten() {
                let name = e.file_name();
                if name.to_string_lossy().ends_with(".json") {
                    let dest = new_dir.join(&name);
                    if !dest.exists() {
                        let _ = std::fs::copy(e.path(), &dest);
                    }
                }
            }
        }
    }
}

pub fn run() {
    let state = state::AppState::new(env!("CARGO_PKG_VERSION"));
    migrate_from_base_dir(&state.paths);

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            windows::show_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(state.clone())
        .invoke_handler(tauri::generate_handler![
            commands::get_base_dir,
            commands::get_dotnet_status,
            commands::stop_watching,
            commands::list_projects,
            commands::get_project,
            commands::create_project,
            commands::update_project,
            commands::delete_project,
            commands::get_team,
            commands::set_manual_team,
            commands::get_species_list,
            commands::get_fakemon_list,
            commands::get_fakemon_sprite,
            commands::import_fakemon,
            commands::create_fakemon_entry,
            commands::select_fakemon_sprite,
            commands::delete_fakemon,
            commands::edit_fakemon,
            commands::get_overlay_url,
            commands::get_port,
            commands::get_styles,
            commands::refresh_styles,
            commands::resolve_sprite,
            commands::get_preview_sprite,
            commands::get_games,
            commands::list_presets,
            commands::save_preset,
            commands::delete_preset,
            commands::browse_save_file,
            commands::detect_game,
            commands::open_external,
            commands::get_config,
            commands::save_config,
            commands::get_settings,
            commands::get_version,
            commands::save_settings,
            commands::get_system_fonts,
            commands::open_settings,
            commands::update_settings,
            commands::check_for_updates,
            commands::skip_version,
            commands::download_update,
            commands::dismiss_changelog,
            commands::download_recursos,
            commands::get_download_status,
            commands::cancel_download,
            commands::has_recursos,
            commands::check_recursos_status,
            commands::open_recursos_folder,
            commands::get_log_info,
            commands::read_log_file,
            commands::get_recent_errors,
            commands::export_diagnostic_zip,
        ])
        .setup(move |app| {
            {
                let mut guard = state.app_sink.app_handle.lock().unwrap();
                *guard = Some(app.handle().clone());
            }

            if let Err(e) = setup_tray(app, &state) {
                state
                    .logger
                    .error("App", &format!("Tray creation failed: {}", e));
            }

            let st_server = state.clone();
            tauri::async_runtime::spawn(async move {
                server::start_overlay_server(st_server).await;
            });

            if let Err(e) = windows::create_main_window(app.handle()) {
                state
                    .logger
                    .error("App", &format!("Failed to create main window: {}", e));
            }

            let projects = state.projects.list_all();
            for p in projects {
                let save_path = p.get("savePath").and_then(|v| v.as_str()).unwrap_or("");
                if !save_path.is_empty() {
                    commands::start_watching_for_project(&state, &p);
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let st = window.app_handle().state::<Arc<state::AppState>>();
                    if !st.force_quit.load(Ordering::SeqCst) {
                        let settings = store::load_settings(&st.paths.settings_file);
                        let bg = settings
                            .get("backgroundMode")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        if bg {
                            api.prevent_close();
                            // Destroying the webview releases the WebView2 processes
                            // (state lives in Rust, so the window is recreated on demand).
                            let _ = window.destroy();
                        }
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                // Keep running in the system tray when the last window is destroyed
                // (unless the user explicitly chose Salir).
                let st = app_handle.state::<Arc<state::AppState>>();
                if !st.force_quit.load(Ordering::SeqCst) {
                    api.prevent_exit();
                }
            }
        });
}

/// Helper used by commands to notify the tray menu language change (no-op placeholder:
/// tray labels are read at startup).
pub fn emit_settings_changed(app: &tauri::AppHandle, settings: &serde_json::Value) {
    let _ = app.emit("settings-changed", settings.clone());
}
