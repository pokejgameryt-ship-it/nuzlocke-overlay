//! Parity tests: Rust core vs the original JS implementation (oracle scripts).

use nuzlocke_core::detect_save;
use nuzlocke_core::logger::Logger;
use nuzlocke_core::save_parser;
use nuzlocke_core::sprites::{ResolveOptions, SpritesEngine};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

fn temp_logger() -> Arc<Logger> {
    let dir = std::env::temp_dir().join("nuzlocke-rust-test-logs");
    let _ = std::fs::create_dir_all(&dir);
    Arc::new(Logger::new(dir))
}

#[test]
fn sprite_resolution_matches_js_oracle() {
    let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("sprites_oracle.json");
    if !fixture_path.exists() {
        eprintln!("skipping: fixture {} not found (run node scripts/oracle-sprites.js)", fixture_path.display());
        return;
    }
    let data: Value = serde_json::from_str(&std::fs::read_to_string(&fixture_path).unwrap()).unwrap();
    let root = PathBuf::from(data["root"].as_str().unwrap());
    if !root.exists() {
        eprintln!("skipping: sprites root {} does not exist", root.display());
        return;
    }
    let engine = SpritesEngine::new(root, temp_logger());
    let cases = data["cases"].as_array().unwrap();
    let mut mismatches = Vec::new();
    for case in cases {
        let style_id = case["styleId"].as_str().unwrap().to_string();
        let style_path = case["stylePath"].as_str().unwrap().to_string();
        let species = case["species"].as_i64().unwrap();
        let form = case["form"].as_str().map(|s| s.to_string());
        let shiny = case["shiny"].as_bool().unwrap_or(false);
        let gender = case["gender"].as_str().map(|s| s.to_string());
        let expected = case["result"].as_str().map(|s| s.to_string());

        let opts = ResolveOptions {
            form,
            shiny,
            gender,
            style_id: Some(style_id.clone()),
        };
        let actual = engine.resolve(Some(&style_path), species, &opts);
        if actual != expected {
            mismatches.push(format!(
                "style={} species={} form={:?} shiny={} gender={:?}\n  expected={:?}\n  actual={:?}",
                style_id, species, opts.form, shiny, opts.gender, expected, actual
            ));
        }
    }
    if !mismatches.is_empty() {
        panic!(
            "{} / {} mismatches between Rust and JS sprite resolution:\n{}",
            mismatches.len(),
            cases.len(),
            mismatches.iter().take(25).cloned().collect::<Vec<_>>().join("\n")
        );
    }
    eprintln!("OK: {} sprite cases match JS oracle", cases.len());
}

fn node_oracle(save_path: &str, game_info: &Value) -> Option<Value> {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("scripts")
        .join("oracle-parser.js");
    let output = Command::new("node")
        .arg(&script)
        .arg(save_path)
        .arg(game_info.to_string())
        .output()
        .ok()?;
    if !output.status.success() {
        eprintln!("node oracle failed: {}", String::from_utf8_lossy(&output.stderr));
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

#[test]
fn parser_and_detect_match_js_oracle_on_real_projects() {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let projects_dir = PathBuf::from(&appdata).join("nuzlocke-overlay").join("projects");
    if !projects_dir.exists() {
        eprintln!("skipping: no projects dir at {}", projects_dir.display());
        return;
    }
    let logger = temp_logger();
    let games = nuzlocke_core::store::games_list();
    let mut checked = 0usize;
    let mut failures = Vec::new();

    let mut files: Vec<PathBuf> = std::fs::read_dir(&projects_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "json").unwrap_or(false))
        .collect();
    files.sort();

    for file in files {
        let project: Value = match std::fs::read_to_string(&file).ok().and_then(|s| serde_json::from_str(&s).ok()) {
            Some(v) => v,
            None => continue,
        };
        let save_path = project.get("savePath").and_then(|v| v.as_str()).unwrap_or("");
        if save_path.is_empty() || !std::path::Path::new(save_path).exists() {
            continue;
        }
        let pname = project.get("name").and_then(|v| v.as_str()).unwrap_or("?").to_string();
        let game_id = project
            .get("game")
            .and_then(|g| g.get("version"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let game_info = match games.iter().find(|g| g.get("id").and_then(|v| v.as_str()) == Some(game_id)) {
            Some(g) => {
                let mut gi = g.clone();
                gi.as_object_mut().unwrap().insert("version".into(), Value::String(game_id.to_string()));
                gi
            }
            None => match project.get("game") {
                Some(g) => g.clone(),
                None => continue,
            },
        };
        let buffer = match std::fs::read(save_path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let Some(oracle) = node_oracle(save_path, &game_info) else {
            failures.push(format!("node oracle failed for {} ({})", pname, save_path));
            continue;
        };

        let rust_detect = detect_save::detect(&buffer, &logger);
        let rust_native = save_parser::parse(&buffer, &game_info, &logger);

        let js_detect = oracle.get("detect").cloned().unwrap_or(Value::Null);
        let js_native = oracle.get("native").cloned().unwrap_or(Value::Null);

        let rust_detect_v = rust_detect.unwrap_or(Value::Null);
        let rust_native_v = Value::Array(rust_native);

        if rust_detect_v != js_detect {
            failures.push(format!(
                "DETECT mismatch for {} ({})\n  js={}\n  rs={}",
                pname, save_path, js_detect, rust_detect_v
            ));
        }
        if rust_native_v != js_native {
            failures.push(format!(
                "PARSER mismatch for {} ({}) gen={}\n  js={}\n  rs={}",
                pname,
                save_path,
                game_info.get("generation").map(|v| v.to_string()).unwrap_or_default(),
                js_native,
                rust_native_v
            ));
        }
        checked += 1;
    }

    if !failures.is_empty() {
        panic!("{} failures:\n{}", failures.len(), failures.join("\n"));
    }
    if checked == 0 {
        eprintln!("skipping: no existing save files from projects");
    } else {
        eprintln!("OK: {} real saves match JS oracle (detect + native parser)", checked);
    }
}
