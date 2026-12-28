//! JSON stores compatible with the Electron app's project-manager.js,
//! preset-manager.js and config/settings files.

use crate::util::js_string;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_SETTINGS: &str = r#"{"language":"es","backgroundMode":true,"lastSeenVersion":""}"#;

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn default_slots() -> Value {
    let mut slots = Vec::new();
    let slot_width = 120.0_f64;
    let slot_height = 120.0_f64;
    let start_x = (1920.0 - (6.0 * slot_width + 5.0 * 20.0)) / 2.0;
    let y = 480.0;
    for i in 0..6 {
        let x = (start_x + (i as f64) * (slot_width + 20.0)).round();
        slots.push(json!({
            "x": x,
            "y": y,
            "width": slot_width,
            "height": slot_height,
        }));
    }
    Value::Array(slots)
}

pub fn default_manual_team() -> Value {
    let entry = json!({"speciesId": 0, "nickname": "", "form": null});
    Value::Array(vec![entry; 6])
}

pub struct ProjectManager {
    pub dir: PathBuf,
}

impl ProjectManager {
    pub fn new(base_dir: &Path) -> Self {
        let dir = base_dir.join("projects");
        let _ = fs::create_dir_all(&dir);
        ProjectManager { dir }
    }

    fn generate_id() -> String {
        let bytes: [u8; 8] = rand::random();
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    pub fn list_all(&self) -> Vec<Value> {
        let mut projects = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.dir) {
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().map(|e| e == "json").unwrap_or(false))
                .collect();
            files.sort();
            for file in files {
                if let Ok(content) = fs::read_to_string(&file) {
                    match serde_json::from_str::<Value>(&content) {
                        Ok(v) => projects.push(v),
                        Err(_) => {
                            eprintln!("Skipping invalid project file: {}", file.display());
                        }
                    }
                }
            }
        }
        projects
    }

    pub fn get(&self, project_id: &str) -> Option<Value> {
        let file = self.dir.join(format!("{}.json", project_id));
        let content = fs::read_to_string(&file).ok()?;
        serde_json::from_str(&content).ok()
    }

    pub fn create(&self, data: &Value) -> Value {
        let id = Self::generate_id();
        let get = |key: &str| data.get(key).cloned().unwrap_or(Value::Null);
        let name = match data.get("name") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(v) if !v.is_null() => js_string(v),
            _ => "Nuevo Proyecto".to_string(),
        };
        let input_mode = match data.get("inputMode") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => "auto".to_string(),
        };
        let save_path = data.get("savePath").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let game = match data.get("game") {
            Some(v) if !v.is_null() => v.clone(),
            _ => json!({"generation": 8, "saveType": "gen8", "version": "auto", "autoDetected": true}),
        };
        let sprite_style = data.get("spriteStyle").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let sprite_style_path = data.get("spriteStylePath").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let show_names = data.get("showNames").map(|v| crate::util::is_truthy(v)).unwrap_or(true);
        let use_placeholder = data.get("usePlaceholder").map(|v| crate::util::is_truthy(v)).unwrap_or(false);
        let placeholder_sprite_id = match data.get("placeholderSpriteId") {
            Some(v) if crate::util::is_truthy(v) => v.clone(),
            _ => json!(""),
        };
        let manual_team = match get("manualTeam") {
            Value::Null => default_manual_team(),
            v => {
                if crate::util::is_truthy(&v) {
                    v
                } else {
                    default_manual_team()
                }
            }
        };
        let slots = match get("slots") {
            v if crate::util::is_truthy(&v) => v,
            _ => default_slots(),
        };
        let now = now_iso();
        let mut obj = Map::new();
        obj.insert("id".into(), json!(id));
        obj.insert("name".into(), json!(name));
        obj.insert("inputMode".into(), json!(input_mode));
        obj.insert("savePath".into(), json!(save_path));
        obj.insert("game".into(), game);
        obj.insert("spriteStyle".into(), json!(sprite_style));
        obj.insert("spriteStylePath".into(), json!(sprite_style_path));
        obj.insert("showNames".into(), json!(show_names));
        obj.insert("usePlaceholder".into(), json!(use_placeholder));
        obj.insert("placeholderSpriteId".into(), placeholder_sprite_id);
        obj.insert("manualTeam".into(), manual_team);
        obj.insert("slots".into(), slots);
        obj.insert("createdAt".into(), json!(now));
        obj.insert("updatedAt".into(), json!(now));
        let project = Value::Object(obj);
        let file = self.dir.join(format!("{}.json", id));
        if let Ok(s) = serde_json::to_string_pretty(&project) {
            let _ = fs::write(&file, s);
        }
        project
    }

    pub fn update(&self, project_id: &str, data: &Value) -> Option<Value> {
        let existing = self.get(project_id)?;
        let mut updated = existing;
        if let (Some(dst), Some(src)) = (updated.as_object_mut(), data.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
            dst.insert("id".to_string(), json!(project_id));
            dst.insert("updatedAt".to_string(), json!(now_iso()));
        }
        let file = self.dir.join(format!("{}.json", project_id));
        if let Ok(s) = serde_json::to_string_pretty(&updated) {
            let _ = fs::write(&file, s);
        }
        Some(updated)
    }

    pub fn delete(&self, project_id: &str) -> bool {
        let file = self.dir.join(format!("{}.json", project_id));
        if file.exists() {
            let _ = fs::remove_file(file);
            return true;
        }
        false
    }
}

pub struct PresetManager {
    pub dir: PathBuf,
}

impl PresetManager {
    pub fn new(base_dir: &Path) -> Self {
        let dir = base_dir.join("presets");
        let _ = fs::create_dir_all(&dir);
        PresetManager { dir }
    }

    fn generate_id() -> String {
        let bytes: [u8; 6] = rand::random();
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    pub fn list_all(&self) -> Vec<Value> {
        let mut presets = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "json").unwrap_or(false) {
                    if let Ok(c) = fs::read_to_string(&p) {
                        if let Ok(v) = serde_json::from_str::<Value>(&c) {
                            presets.push(v);
                        }
                    }
                }
            }
        }
        presets
    }

    pub fn get(&self, preset_id: &str) -> Option<Value> {
        let file = self.dir.join(format!("{}.json", preset_id));
        serde_json::from_str(&fs::read_to_string(file).ok()?).ok()
    }

    pub fn create(&self, data: &Value) -> Value {
        let id = Self::generate_id();
        let name = data
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Preset sin nombre")
            .to_string();
        let canvas_size = data
            .get("canvasSize")
            .cloned()
            .filter(crate::util::is_truthy)
            .unwrap_or_else(|| json!({"width": 1920, "height": 1080}));
        let slots = data.get("slots").cloned().filter(crate::util::is_truthy).unwrap_or_else(|| json!([]));
        let nickname_slots = data
            .get("nicknameSlots")
            .cloned()
            .filter(crate::util::is_truthy)
            .unwrap_or_else(|| json!([]));
        let nickname_style = data
            .get("nicknameStyle")
            .cloned()
            .filter(crate::util::is_truthy)
            .unwrap_or_else(|| json!({}));
        let style = data.get("style").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let show_names = data.get("showNames").map(crate::util::is_truthy).unwrap_or(true);
        let preset = json!({
            "id": id,
            "name": name,
            "canvasSize": canvas_size,
            "slots": slots,
            "nicknameSlots": nickname_slots,
            "nicknameStyle": nickname_style,
            "style": style,
            "showNames": show_names,
            "createdAt": now_iso(),
        });
        let file = self.dir.join(format!("{}.json", id));
        if let Ok(s) = serde_json::to_string_pretty(&preset) {
            let _ = fs::write(&file, s);
        }
        preset
    }

    pub fn delete(&self, preset_id: &str) -> bool {
        let file = self.dir.join(format!("{}.json", preset_id));
        if file.exists() {
            let _ = fs::remove_file(file);
            return true;
        }
        false
    }
}

pub fn load_config(config_file: &Path) -> Value {
    if let Ok(c) = fs::read_to_string(config_file) {
        if let Ok(v) = serde_json::from_str::<Value>(&c) {
            return v;
        }
    }
    json!({"port": 19876})
}

pub fn save_config(config_file: &Path, config: &Value) {
    if let Some(parent) = config_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(s) = serde_json::to_string_pretty(config) {
        let _ = fs::write(config_file, s);
    }
}

pub fn load_settings(settings_file: &Path) -> Value {
    let defaults: Value = serde_json::from_str(DEFAULT_SETTINGS).unwrap();
    let mut base = defaults;
    if let Ok(c) = fs::read_to_string(settings_file) {
        if let Ok(v) = serde_json::from_str::<Value>(&c) {
            if let (Some(dst), Some(src)) = (base.as_object_mut(), v.as_object()) {
                for (k, val) in src {
                    dst.insert(k.clone(), val.clone());
                }
            }
        }
    }
    base
}

pub fn save_settings(settings_file: &Path, settings: &Value) {
    if let Some(parent) = settings_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(s) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(settings_file, s);
    }
}

pub fn games_list() -> Vec<Value> {
    vec![
        json!({"id":"red","name":"Pokemon Rojo","generation":1,"saveType":"gen1"}),
        json!({"id":"blue","name":"Pokemon Azul","generation":1,"saveType":"gen1"}),
        json!({"id":"yellow","name":"Pokemon Amarillo","generation":1,"saveType":"gen1"}),
        json!({"id":"gold","name":"Pokemon Oro","generation":2,"saveType":"gen2"}),
        json!({"id":"silver","name":"Pokemon Plata","generation":2,"saveType":"gen2"}),
        json!({"id":"crystal","name":"Pokemon Cristal","generation":2,"saveType":"gen2"}),
        json!({"id":"ruby","name":"Pokemon Rubi","generation":3,"saveType":"gen3","encrypted":true}),
        json!({"id":"sapphire","name":"Pokemon Zafiro","generation":3,"saveType":"gen3","encrypted":true}),
        json!({"id":"emerald","name":"Pokemon Esmeralda","generation":3,"saveType":"gen3","encrypted":true}),
        json!({"id":"firered","name":"Pokemon Rojo Fuego","generation":3,"saveType":"gen3"}),
        json!({"id":"leafgreen","name":"Pokemon Verde Hoja","generation":3,"saveType":"gen3"}),
        json!({"id":"radicalred","name":"Pokemon Radical Red (Fangame)","generation":3,"saveType":"gen3","fangame":true}),
        json!({"id":"diamond","name":"Pokemon Diamante","generation":4,"saveType":"gen4"}),
        json!({"id":"pearl","name":"Pokemon Perla","generation":4,"saveType":"gen4"}),
        json!({"id":"platinum","name":"Pokemon Platino","generation":4,"saveType":"gen4"}),
        json!({"id":"heartgold","name":"Pokemon HeartGold","generation":4,"saveType":"gen4"}),
        json!({"id":"soulsilver","name":"Pokemon SoulSilver","generation":4,"saveType":"gen4"}),
        json!({"id":"black","name":"Pokemon Negro","generation":5,"saveType":"gen5"}),
        json!({"id":"white","name":"Pokemon Blanco","generation":5,"saveType":"gen5"}),
        json!({"id":"black2","name":"Pokemon Negro 2","generation":5,"saveType":"gen5"}),
        json!({"id":"white2","name":"Pokemon Blanco 2","generation":5,"saveType":"gen5"}),
        json!({"id":"x","name":"Pokemon X","generation":6,"saveType":"gen6"}),
        json!({"id":"y","name":"Pokemon Y","generation":6,"saveType":"gen6"}),
        json!({"id":"omegaruby","name":"Pokemon Omega Ruby","generation":6,"saveType":"gen6"}),
        json!({"id":"alphasapphire","name":"Pokemon Alpha Sapphire","generation":6,"saveType":"gen6"}),
        json!({"id":"sun","name":"Pokemon Sol","generation":7,"saveType":"gen7"}),
        json!({"id":"moon","name":"Pokemon Luna","generation":7,"saveType":"gen7"}),
        json!({"id":"ultrasun","name":"Pokemon Ultra Sol","generation":7,"saveType":"gen7"}),
        json!({"id":"ultramoon","name":"Pokemon Ultra Luna","generation":7,"saveType":"gen7"}),
        json!({"id":"sword","name":"Pokemon Espada","generation":8,"saveType":"gen8swsh"}),
        json!({"id":"shield","name":"Pokemon Escudo","generation":8,"saveType":"gen8swsh"}),
        json!({"id":"brilliantdiamond","name":"Pokemon Diamante Brillante","generation":8,"saveType":"gen8bdsp"}),
        json!({"id":"shiningpearl","name":"Pokemon Perla Reluciente","generation":8,"saveType":"gen8bdsp"}),
        json!({"id":"scarlet","name":"Pokemon Escarlata","generation":9,"saveType":"gen9"}),
        json!({"id":"violet","name":"Pokemon Violeta","generation":9,"saveType":"gen9"}),
    ]
}

pub fn find_game(game_id: &str) -> Option<Value> {
    games_list()
        .into_iter()
        .find(|g| g.get("id").and_then(|v| v.as_str()) == Some(game_id))
}
