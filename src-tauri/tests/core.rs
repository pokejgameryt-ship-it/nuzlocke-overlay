//! Integration tests for the Rust core: overlay server, SSE, watcher, sprite
//! index/cache, placeholder toggling and hash dedup.

use nuzlocke_core::commands;
use nuzlocke_core::paths::Paths;
use nuzlocke_core::server;
use nuzlocke_core::sse::SseMsg;
use nuzlocke_core::state::AppState;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn make_test_paths(tmp: &Path, sprites_root: &Path) -> Paths {
    Paths {
        base_dir: tmp.to_path_buf(),
        user_data: tmp.to_path_buf(),
        app_dir: tmp.to_path_buf(),
        sprites_root: sprites_root.to_path_buf(),
        fakemon_dir: tmp.join("Fakemon"),
        config_file: tmp.join("config.json"),
        settings_file: tmp.join("settings.json"),
        logs_dir: tmp.join("logs"),
        cache_dir: tmp.join("cache"),
        pkhex_dir: tmp.join("pkhex"),
    }
}

fn create_fake_style(root: &Path, style_name: &str, files: &[&str]) {
    let dir = root.join("Gen7").join(style_name);
    fs::create_dir_all(&dir).unwrap();
    for f in files {
        fs::write(dir.join(f), b"fake-image-bytes").unwrap();
    }
    // A style directory is only recognized as a style when it has >= 51 files
    // (see scanDir in src/sprite-scanner.js: smaller dirs are merged as variants).
    for i in 1..=60u32 {
        let filler = format!("{:03}.png", 200 + i);
        let p = dir.join(&filler);
        if !p.exists() {
            fs::write(p, b"fake-image-bytes").unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn core_engine_smoke() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let sprites_root = root.join("Sprites");
    create_fake_style(&sprites_root, "Test Style", &["000.png", "094.png", "209.png", "394.png", "072.png", "688.png"]);
    create_fake_style(&sprites_root, "Other Style", &["000.png", "209.png", "394.png", "072.png", "688.png"]);

    // Copy the Radical Red save into a temp dir (fangame -> native parser)
    let rr_src = "D:\\Roms\\Roms GBA\\ROMHACKS\\Pokemon - FireRed Version (USA) (patched).sav";
    if !Path::new(rr_src).exists() {
        eprintln!("skipping: Radical Red save not found at {}", rr_src);
        return;
    }
    let save_dir = root.join("save");
    fs::create_dir_all(&save_dir).unwrap();
    let save_path = save_dir.join("rr.sav");
    fs::copy(rr_src, &save_path).unwrap();

    let paths = make_test_paths(root, &sprites_root);
    let state = AppState::new_with_paths(paths, "2.0.0-beta.1");

    // Bind overlay server on an ephemeral port
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    state.port.store(port, std::sync::atomic::Ordering::SeqCst);
    let router = server::build_router(state.clone());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();

    // 1. Overlay page + embedded assets
    let res = client.get(format!("{}/overlay/demo", base)).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let body = res.text().await.unwrap();
    assert!(body.contains("overlay"), "overlay html served");
    let res = client.get(format!("{}/js/overlay.js", base)).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let res = client.get(format!("{}/css/overlay.css", base)).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);

    // 2. Static sprite serving + immutable cache header
    let res = client
        .get(format!("{}/sprites/Gen7/Test%20Style/209.png", base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert_eq!(
        res.headers().get("cache-control").and_then(|v| v.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );
    // Path traversal rejected
    let res = client.get(format!("{}/sprites/../config.json", base)).send().await.unwrap();
    assert!(res.status().as_u16() == 403 || res.status().as_u16() == 404);
    // Missing file -> 404
    let res = client.get(format!("{}/sprites/Gen7/Test%20Style/999.png", base)).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 404);

    // 3. Create auto project (fangame Radical Red, gen3) and start watching
    let project = state.projects.create(&json!({
        "name": "RR Test",
        "inputMode": "auto",
        "savePath": save_path.to_string_lossy(),
        "game": {"generation": 3, "saveType": "gen3", "version": "radicalred", "fangame": true},
        "spriteStyle": "gen7-test-style",
        "spriteStylePath": "Gen7/Test Style",
        "usePlaceholder": false,
    }));
    let pid = project.get("id").and_then(|v| v.as_str()).unwrap().to_string();

    // 4. API project returns the project
    let res = client.get(format!("{}/api/projects/{}", base, pid)).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let fetched: Value = res.json().await.unwrap();
    assert_eq!(fetched["name"], "RR Test");

    // 5. Subscribe to SSE and start watching
    let mut rx = state.sse.subscribe(&pid);
    commands::start_watching_for_project(&state, &project);

    // Wait for team via SSE (initial parse has a 2s delay)
    let msg = tokio::time::timeout(Duration::from_secs(8), rx.recv())
        .await
        .expect("SSE team update within 8s")
        .unwrap();
    let team_json = match msg {
        SseMsg::Team(t) => t,
        other => panic!("expected Team SSE message, got {:?}", other),
    };
    let team: Vec<Value> = serde_json::from_str(&team_json).unwrap();
    assert_eq!(team.len(), 4, "RR save has 4 Pokemon in party");
    assert!(team[0]["spriteUrl"].as_str().unwrap().starts_with("/sprites/Gen7/Test Style/"));
    assert!(team[0].get("speciesId").is_some());

    // HTTP /api/team returns the same cached team
    let res = client.get(format!("{}/api/team/{}", base, pid)).send().await.unwrap();
    let api_team: Value = res.json().await.unwrap();
    assert_eq!(api_team["team"].as_array().unwrap().len(), 4);

    // 6. Change style -> team sprites now point to Other Style (no restart)
    state.watcher.update_style(&pid, "gen7-other-style", "Gen7/Other Style", &sprites_root);
    let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("SSE style update")
        .unwrap();
    let team_json = match msg {
        SseMsg::Team(t) => t,
        _ => panic!("expected team"),
    };
    let team: Vec<Value> = serde_json::from_str(&team_json).unwrap();
    assert!(
        team.iter().all(|p| p["spriteUrl"].as_str().unwrap().contains("/Gen7/Other Style/")),
        "all sprites resolved in new style: {:?}",
        team.iter().map(|p| p["spriteUrl"].clone()).collect::<Vec<_>>()
    );

    // 7. Save file changes (content changes) -> next parse must KEEP the new style.
    // The team itself does not change, so no redundant SSE should be emitted;
    // we verify the cached team after the re-parse.
    let mut bytes = fs::read(&save_path).unwrap();
    // Flip a harmless byte inside the save (still a valid Gen3 save of the same size)
    let idx = bytes.len() - 1;
    bytes[idx] ^= 0x01;
    fs::write(&save_path, &bytes).unwrap();
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let team = state.watcher.get_cached_team(&pid);
    assert_eq!(team.len(), 4);
    assert!(
        team.iter().all(|p| p["spriteUrl"].as_str().unwrap().contains("/Gen7/Other Style/")),
        "style must not revert after a new parse: {:?}",
        team.iter().map(|p| p["spriteUrl"].clone()).collect::<Vec<_>>()
    );
    let redundant = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await;
    assert!(redundant.is_err(), "unchanged resolved team must not emit SSE");

    // 8. Placeholder toggle applies immediately (4 -> 6, then back to 4)
    state.watcher.update_placeholder_config(&pid, true);
    state.watcher.update_placeholder(&pid, true);
    let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("SSE placeholder on")
        .unwrap();
    let team: Vec<Value> = match msg {
        SseMsg::Team(t) => serde_json::from_str(&t).unwrap(),
        _ => panic!("expected team"),
    };
    assert_eq!(team.len(), 6, "placeholders fill to 6");
    assert!(team[5]["isPlaceholder"].as_bool().unwrap());
    assert!(team[5]["spriteUrl"].as_str().unwrap().contains("/Gen7/Other Style/000.png"));

    state.watcher.update_placeholder_config(&pid, false);
    state.watcher.update_placeholder(&pid, false);
    let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("SSE placeholder off")
        .unwrap();
    let team: Vec<Value> = match msg {
        SseMsg::Team(t) => serde_json::from_str(&t).unwrap(),
        _ => panic!("expected team"),
    };
    assert_eq!(team.len(), 4, "placeholder removed");

    // 9. Hash dedup: writing the SAME bytes must not trigger a re-parse/SSE
    fs::write(&save_path, &bytes).unwrap();
    let dup = tokio::time::timeout(Duration::from_millis(2500), rx.recv()).await;
    assert!(dup.is_err(), "unchanged save content must not produce SSE updates");

    // 10. Manual mode team via API (absolute URLs, placeholder)
    let manual_project = state.projects.create(&json!({
        "name": "Manual",
        "inputMode": "manual",
        "manualTeam": [
            {"speciesId": 94, "nickname": "Gengar", "form": null},
            {"speciesId": 0, "nickname": "", "form": null},
            {"speciesId": 0, "nickname": "", "form": null},
            {"speciesId": 0, "nickname": "", "form": null},
            {"speciesId": 0, "nickname": "", "form": null},
            {"speciesId": 0, "nickname": "", "form": null}
        ],
        "spriteStyle": "gen7-test-style",
        "spriteStylePath": "Gen7/Test Style",
        "usePlaceholder": true,
    }));
    let mpid = manual_project.get("id").and_then(|v| v.as_str()).unwrap().to_string();
    let res = client.get(format!("{}/api/team/{}", base, mpid)).send().await.unwrap();
    let mteam: Value = res.json().await.unwrap();
    let arr = mteam["team"].as_array().unwrap();
    assert_eq!(arr.len(), 6);
    assert_eq!(arr[0]["spriteUrl"], format!("http://127.0.0.1:{}/sprites/Gen7/Test Style/094.png", port));
    assert_eq!(arr[1]["spriteUrl"], format!("http://127.0.0.1:{}/sprites/Gen7/Test Style/000.png", port));
    assert!(arr[1]["isPlaceholder"].as_bool().unwrap());

    // 11. SSE endpoint over HTTP delivers the manual team on config update?
    // (covered by broadcast hub above; just check the endpoint returns event-stream)
    let res = client
        .get(format!("{}/events/{}", base, mpid))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert!(res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").contains("text/event-stream"));
    drop(res);

    state.watcher.stop_watching(&pid);
    server_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_team_flow_and_placeholders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let sprites_root = root.join("Sprites");
    create_fake_style(&sprites_root, "Test Style", &["025.png", "000.png"]);

    let paths = make_test_paths(root, &sprites_root);
    let state: Arc<AppState> = AppState::new_with_paths(paths, "2.0.0-beta.1");

    let project = state.projects.create(&json!({
        "name": "Manual Test",
        "inputMode": "manual",
        "spriteStyle": "gen7-test-style",
        "spriteStylePath": "Gen7/Test Style",
        "usePlaceholder": true,
        "manualTeam": [
            {"speciesId": 25, "nickname": "Pika", "form": null},
            {"speciesId": -2, "nickname": "Huevo", "form": null},
            {"speciesId": 0, "nickname": "", "form": null},
            {"speciesId": 0, "nickname": "", "form": null},
            {"speciesId": 0, "nickname": "", "form": null},
            {"speciesId": 0, "nickname": "", "form": null}
        ],
    }));
    let pid = project["id"].as_str().unwrap();
    let team = state.watcher.get_cached_team(pid);
    assert!(team.is_empty());
    // manual team through helper
    let manual = nuzlocke_core::team::manual_team_for_project(&state, &project);
    assert_eq!(manual.len(), 6);
    assert!(manual[0]["spriteUrl"].as_str().unwrap().ends_with("/sprites/Gen7/Test Style/025.png"));
    // speciesId -2 (Huevo) resolves the placeholder sprite directly (no isPlaceholder flag,
    // same as main.js /api/team manual mode)
    assert!(manual[1]["spriteUrl"].as_str().unwrap().ends_with("/sprites/Gen7/Test Style/000.png"));
    assert!(manual[1].get("isPlaceholder").is_none());
    // Empty slot is filled by usePlaceholder
    assert!(manual[2]["isPlaceholder"].as_bool().unwrap());
    assert!(manual[2]["spriteUrl"].as_str().unwrap().ends_with("/sprites/Gen7/Test Style/000.png"));
}
