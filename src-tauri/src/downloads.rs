//! Sprite pack downloads (ZIP manifest flow), ported from main.js
//! (download-recursos / doZipDownload / has-recursos / check-recursos-status).
//! Uses reqwest (async streaming) + the zip crate instead of Node https + extract-zip.

use crate::state::AppState;
use crate::util::read_u32_le;
use futures::StreamExt;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Emitter;

pub const SPRITES_ZIP_MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/pokejgameryt-ship-it/nuzlocke-overlay/master/sprites-manifest.json";
pub const SPRITES_ZIP_BASE_URL: &str =
    "https://github.com/pokejgameryt-ship-it/nuzlocke-overlay/releases/download/sprites-v1/";
pub const GDRIVE_LEGACY_MANIFEST: &str =
    "https://raw.githubusercontent.com/pokejgameryt-ship-it/nuzlocke-overlay/master/public/recursos-manifest.json";
pub const GDRIVE_DOWNLOAD_URL: &str = "https://drive.google.com/uc?export=download";

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("NuzlockeOverlay")
        .redirect(reqwest::redirect::Policy::limited(10))
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub async fn fetch_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    Ok(bytes.to_vec())
}

pub async fn fetch_json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let bytes = fetch_bytes(client, url).await?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

pub async fn download_to_file(client: &reqwest::Client, url: &str, dest: &Path) -> Result<(), String> {
    if let Some(dir) = dest.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| format!("create {}: {}", dest.display(), e))?;
    use tokio::io::AsyncWriteExt;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| e.to_string())?;
        file.write_all(&bytes).await.map_err(|e| e.to_string())?;
    }
    file.flush().await.map_err(|e| e.to_string())?;
    Ok(())
}

pub fn fmt_bytes(b: u64) -> String {
    if b < 1_048_576 {
        format!("{} KB", b / 1024)
    } else if b < 1_073_741_824 {
        format!("{} MB", b / 1_048_576)
    } else {
        format!("{:.1} GB", b as f64 / 1_073_741_824.0)
    }
}

pub fn send_download_progress(state: &AppState, app: Option<&tauri::AppHandle>, data: Value) {
    {
        let mut guard = state.download.lock().unwrap();
        let mut merged = guard.clone().unwrap_or(json!({}));
        if let (Some(dst), Some(src)) = (merged.as_object_mut(), data.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        *guard = Some(merged);
    }
    if let Some(app) = app {
        let _ = app.emit("download-progress", data);
    }
}

pub fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(enclosed) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let out_path: PathBuf = dest_dir.join(&enclosed);
        if entry.is_dir() {
            let _ = fs::create_dir_all(&out_path);
            continue;
        }
        if let Some(parent) = out_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut out_file = File::create(&out_path).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 65536];
        loop {
            let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out_file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub async fn run_download(state: Arc<AppState>, app: Option<tauri::AppHandle>) -> Value {
    state.download_cancel.store(false, Ordering::SeqCst);
    let dest_dir = state.paths.user_data.join("Recursos");
    let sprites_dir = dest_dir.join("Sprites");
    let _ = fs::create_dir_all(&sprites_dir);
    let client = http_client();

    let zip_manifest = match fetch_bytes(&client, SPRITES_ZIP_MANIFEST_URL).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok(),
        Err(e) => {
            send_download_progress(&state, app.as_ref(), json!({"status": "listing", "message": format!("Checking for sprite packs... ({})", e)}));
            None
        }
    };

    if let Some(zips) = zip_manifest
        .as_ref()
        .and_then(|m| m.get("zips"))
        .and_then(|z| z.as_array())
        .cloned()
    {
        if !zips.is_empty() {
            return do_zip_download(state, app, &client, &sprites_dir, zips).await;
        }
    }

    send_download_progress(
        &state,
        app.as_ref(),
        json!({"status": "error", "message": "Sprite pack manifest not available"}),
    );
    json!({"success": false, "error": "Sprite pack manifest not available"})
}

async fn do_zip_download(
    state: Arc<AppState>,
    app: Option<tauri::AppHandle>,
    client: &reqwest::Client,
    sprites_dir: &Path,
    zips: Vec<Value>,
) -> Value {
    let total_zips = zips.len();
    let total_bytes: u64 = zips
        .iter()
        .map(|z| z.get("size").and_then(|v| v.as_u64()).unwrap_or(0))
        .sum();

    send_download_progress(
        &state,
        app.as_ref(),
        json!({
            "status": "downloading",
            "message": format!("{} sprite packs to download...", total_zips),
            "current": 0,
            "total": total_zips,
            "bytesTotal": total_bytes,
            "bytesDownloaded": 0,
            "isZipMode": true,
        }),
    );

    let tmp_dir = state.paths.user_data.join("Recursos").join("_zip_temp");
    let _ = fs::create_dir_all(&tmp_dir);

    let done_counter = Arc::new(AtomicUsize::new(0));
    let dl_bytes = Arc::new(std::sync::Mutex::new(0u64));
    let idx = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();

    for _ in 0..3 {
        let state = state.clone();
        let app = app.clone();
        let client = client.clone();
        let zips = zips.clone();
        let tmp_dir = tmp_dir.clone();
        let sprites_dir = sprites_dir.to_path_buf();
        let done_counter = done_counter.clone();
        let dl_bytes = dl_bytes.clone();
        let idx = idx.clone();
        handles.push(tokio::spawn(async move {
            loop {
                if state.download_cancel.load(Ordering::SeqCst) {
                    break;
                }
                let i = idx.fetch_add(1, Ordering::SeqCst);
                if i >= zips.len() {
                    break;
                }
                let zip = &zips[i];
                let name = zip.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if name.is_empty() {
                    done_counter.fetch_add(1, Ordering::SeqCst);
                    continue;
                }
                let zip_path = tmp_dir.join(&name);
                let url = zip
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{}{}", SPRITES_ZIP_BASE_URL, name));
                if !zip_path.exists() {
                    if let Err(e) = download_to_file(&client, &url, &zip_path).await {
                        state.logger.error("Download", &format!("ZIP failed {}: {}", name, e));
                        done_counter.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                }
                {
                    let mut b = dl_bytes.lock().unwrap();
                    *b += zip.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                }
                let zp = zip_path.clone();
                let sd = sprites_dir.clone();
                let res = tokio::task::spawn_blocking(move || extract_zip(&zp, &sd)).await;
                if let Err(e) = res {
                    state.logger.error("Download", &format!("ZIP extract failed {}: {}", name, e));
                }
                let done = done_counter.fetch_add(1, Ordering::SeqCst) + 1;
                let bytes = *dl_bytes.lock().unwrap();
                send_download_progress(
                    &state,
                    app.as_ref(),
                    json!({
                        "status": "downloading",
                        "message": format!("{}/{} packs ({} / {})", done, total_zips, fmt_bytes(bytes), fmt_bytes(total_bytes)),
                        "current": done,
                        "total": total_zips,
                        "bytesTotal": total_bytes,
                        "bytesDownloaded": bytes,
                        "isZipMode": true,
                    }),
                );
            }
        }));
    }
    for h in handles {
        let _ = h.await;
    }

    let _ = fs::remove_dir_all(&tmp_dir);

    // Marker with expected file count from legacy manifest
    if let Ok(bytes) = fetch_bytes(client, GDRIVE_LEGACY_MANIFEST).await {
        if let Ok(legacy) = serde_json::from_slice::<Value>(&bytes) {
            let total_files = legacy.get("files").and_then(|f| f.as_array()).map(|a| a.len()).unwrap_or(0);
            let marker_path = state.paths.user_data.join("Recursos").join(".download-marker");
            let _ = fs::write(
                marker_path,
                json!({"total": total_files, "date": now_millis()}).to_string(),
            );
        }
    }

    send_download_progress(
        &state,
        app.as_ref(),
        json!({
            "status": "done",
            "message": "Download complete",
            "current": total_zips,
            "total": total_zips,
            "bytesTotal": total_bytes,
            "bytesDownloaded": total_bytes,
            "isZipMode": true,
        }),
    );

    state.sprites.invalidate();
    let styles = state.sprites.list_styles();
    if let Some(app) = &app {
        let _ = app.emit("styles-refreshed", styles);
    }
    json!({"success": true, "zips": done_counter.load(Ordering::SeqCst)})
}

pub fn has_recursos(state: &AppState) -> bool {
    let dir = state.paths.user_data.join("Recursos").join("Sprites");
    dir.exists()
        && fs::read_dir(&dir)
            .map(|mut rd| rd.next().is_some())
            .unwrap_or(false)
}

fn count_files_recursive(dir: &Path, counter: &mut usize) {
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if name.ends_with(".png")
                    || name.ends_with(".gif")
                    || name.ends_with(".jpg")
                    || name.ends_with(".jpeg")
                    || name.ends_with(".webp")
                {
                    *counter += 1;
                }
            } else if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                count_files_recursive(&e.path(), counter);
            }
        }
    }
}

pub async fn check_recursos_status(state: &AppState) -> Value {
    let sprites_dir = state.paths.user_data.join("Recursos").join("Sprites");
    let marker_path = state.paths.user_data.join("Recursos").join(".download-marker");
    let is_empty = !sprites_dir.exists()
        || fs::read_dir(&sprites_dir).map(|mut rd| rd.next().is_none()).unwrap_or(true);
    if is_empty {
        return json!({"total": 0, "downloaded": 0, "status": "none"});
    }

    let mut expected_total: usize = 0;
    if let Ok(content) = fs::read_to_string(&marker_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&content) {
            expected_total = v.get("total").and_then(|t| t.as_u64()).unwrap_or(0) as usize;
        }
    }

    if expected_total == 0 {
        let client = http_client();
        if let Ok(bytes) = fetch_bytes(&client, SPRITES_ZIP_MANIFEST_URL).await {
            if let Ok(manifest) = serde_json::from_slice::<Value>(&bytes) {
                if manifest.get("zips").is_some() {
                    if let Ok(mdata) = fetch_bytes(&client, GDRIVE_LEGACY_MANIFEST).await {
                        if let Ok(lm) = serde_json::from_slice::<Value>(&mdata) {
                            expected_total = lm.get("files").and_then(|f| f.as_array()).map(|a| a.len()).unwrap_or(0);
                        }
                    }
                }
            }
        }
        if expected_total == 0 {
            let client = http_client();
            if let Ok(mdata) = fetch_bytes(&client, GDRIVE_LEGACY_MANIFEST).await {
                if let Ok(lm) = serde_json::from_slice::<Value>(&mdata) {
                    expected_total = lm.get("files").and_then(|f| f.as_array()).map(|a| a.len()).unwrap_or(0);
                }
            }
        }
        if expected_total > 0 {
            let _ = fs::write(&marker_path, json!({"total": expected_total, "date": now_millis()}).to_string());
        }
    }

    let mut downloaded = 0usize;
    count_files_recursive(&sprites_dir, &mut downloaded);

    let status = if expected_total > 0 && downloaded < expected_total {
        "partial"
    } else if downloaded == 0 {
        "none"
    } else {
        "done"
    };
    json!({"total": expected_total, "downloaded": downloaded, "status": status})
}

// Keep read_u32_le used in this module in case we need binary manifest checks
#[allow(dead_code)]
fn _peek_u32(data: &[u8], off: usize) -> u32 {
    read_u32_le(data, off)
}
