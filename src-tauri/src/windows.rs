//! Webview window management (main window + settings window).

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

pub fn create_main_window(app: &AppHandle) -> tauri::Result<()> {
    if app.get_webview_window("main").is_some() {
        return Ok(());
    }
    WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Nuzlocke Overlay")
        .inner_size(1280.0, 800.0)
        .additional_browser_args("--disable-gpu")
        .build()?;
    Ok(())
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    } else if let Err(e) = create_main_window(app) {
        eprintln!("Failed to create main window: {}", e);
    }
}

pub fn show_settings_window(app: &AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("Settings - Nuzlocke Overlay")
        .inner_size(420.0, 320.0)
        .resizable(false)
        .additional_browser_args("--disable-gpu")
        .build()?;
    Ok(())
}
