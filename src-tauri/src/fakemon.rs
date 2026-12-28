//! Fakemon metadata (userData/Fakemon/fakemon.json), same schema as the Electron app.

use crate::paths::Paths;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

pub fn meta_path(paths: &Paths) -> PathBuf {
    paths.fakemon_dir.join("fakemon.json")
}

pub fn ensure_dir(paths: &Paths) {
    let _ = fs::create_dir_all(&paths.fakemon_dir);
}

pub fn load_meta(paths: &Paths) -> Vec<Value> {
    let p = meta_path(paths);
    if let Ok(content) = fs::read_to_string(p) {
        if let Ok(v) = serde_json::from_str::<Value>(&content) {
            if let Some(arr) = v.as_array() {
                return arr.clone();
            }
        }
    }
    Vec::new()
}

pub fn save_meta(paths: &Paths, list: &[Value]) {
    ensure_dir(paths);
    if let Ok(s) = serde_json::to_string_pretty(&Value::Array(list.to_vec())) {
        let _ = fs::write(meta_path(paths), s);
    }
}
