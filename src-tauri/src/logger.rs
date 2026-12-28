//! Structured logger writing the same files as the Electron app:
//! logs/nuzlocke-YYYY-MM-DD.log and logs/nuzlocke-YYYY-MM-DD.jsonl.
//! Writes are buffered (BufWriter) instead of one appendFileSync per line.

use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

struct LogInner {
    log_file: Option<(String, BufWriter<File>)>,
    jsonl_file: Option<(String, BufWriter<File>)>,
}

pub struct Logger {
    log_dir: PathBuf,
    inner: Mutex<LogInner>,
    session_id: String,
    session_meta: Mutex<Option<Value>>,
    debug_enabled: bool,
}

pub fn timestamp() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

pub fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

impl Logger {
    pub fn new(log_dir: PathBuf) -> Self {
        let session_id = {
            let millis = chrono::Utc::now().timestamp_millis();
            let rand_part: u32 = rand::random();
            format!("{:x}", millis as u64) + &format!("{:x}", rand_part)[..4]
        };
        let debug_enabled = std::env::var("NUZLOCKE_DEBUG").map(|v| v == "1").unwrap_or(false);
        Logger {
            log_dir,
            inner: Mutex::new(LogInner {
                log_file: None,
                jsonl_file: None,
            }),
            session_id,
            session_meta: Mutex::new(None),
            debug_enabled,
        }
    }

    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    fn ensure_files(&self, inner: &mut LogInner) {
        let _ = fs::create_dir_all(&self.log_dir);
        let date = today();
        let needs_log = match &inner.log_file {
            Some((d, _)) => d != &date,
            None => true,
        };
        if needs_log {
            let p = self.log_dir.join(format!("nuzlocke-{}.log", date));
            if let Ok(f) = OpenOptions::new().create(true).append(true).open(&p) {
                inner.log_file = Some((date.clone(), BufWriter::new(f)));
            }
        }
        let needs_jsonl = match &inner.jsonl_file {
            Some((d, _)) => d != &date,
            None => true,
        };
        if needs_jsonl {
            let p = self.log_dir.join(format!("nuzlocke-{}.jsonl", date));
            if let Ok(f) = OpenOptions::new().create(true).append(true).open(&p) {
                inner.jsonl_file = Some((date, BufWriter::new(f)));
            }
        }
    }

    pub fn init_session(&self, app_version: &str, settings_path: &Path) {
        self.clean_old_logs(app_version, settings_path);

        let cpu_count = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        let meta = json!({
            "sessionId": self.session_id,
            "appVersion": app_version,
            "os": format!("{} {} ({})", os_name(), os_version(), std::env::consts::ARCH),
            "rustVersion": "rust",
            "electronVersion": "none (Tauri 2 + Rust core)",
            "hostname": hostname(),
            "cpus": cpu_count,
            "startedAt": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        });
        *self.session_meta.lock().unwrap() = Some(meta.clone());
        self.write("INFO", "Session", "=== Session started ===", Some(&meta));
    }

    fn clean_old_logs(&self, current_version: &str, settings_path: &Path) {
        let mut settings: Value = fs::read_to_string(settings_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}));
        let last_version = settings.get("lastLogVersion").and_then(|v| v.as_str()).map(|s| s.to_string());
        if let Some(last) = last_version {
            if last != current_version {
                if let Ok(files) = fs::read_dir(&self.log_dir) {
                    for entry in files.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name.ends_with(".log") || name.ends_with(".jsonl") {
                            let _ = fs::remove_file(entry.path());
                        }
                    }
                }
            }
        }
        if let Some(obj) = settings.as_object_mut() {
            obj.insert("lastLogVersion".to_string(), json!(current_version));
            if let Some(parent) = settings_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(s) = serde_json::to_string_pretty(&settings) {
                let _ = fs::write(settings_path, s);
            }
        }
    }

    fn write(&self, level: &str, category: &str, message: &str, data: Option<&Value>) {
        let mut inner = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        self.ensure_files(&mut inner);

        let ts = timestamp();
        let data_suffix = match data {
            Some(v) => {
                let s = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                format!(" | {}", s)
            }
            None => String::new(),
        };
        let text_line = format!("[{}] [{}] [{}] {}{}\n", ts, level, category, message, data_suffix);
        if let Some((_, ref mut w)) = inner.log_file {
            let _ = w.write_all(text_line.as_bytes());
            let _ = w.flush();
        }

        let mut entry = json!({
            "t": ts,
            "s": self.session_id,
            "l": level,
            "c": category,
            "m": message,
        });
        if let Some(v) = data {
            entry.as_object_mut().unwrap().insert("d".to_string(), v.clone());
        }
        if let Some((_, ref mut w)) = inner.jsonl_file {
            let _ = w.write_all(entry.to_string().as_bytes());
            let _ = w.write_all(b"\n");
            let _ = w.flush();
        }
    }

    pub fn info(&self, category: &str, message: &str) {
        self.write("INFO", category, message, None);
    }

    pub fn info_data(&self, category: &str, message: &str, data: &Value) {
        self.write("INFO", category, message, Some(data));
    }

    pub fn warn(&self, category: &str, message: &str) {
        self.write("WARN", category, message, None);
    }

    pub fn error(&self, category: &str, message: &str) {
        self.write("ERROR", category, message, None);
    }

    pub fn debug(&self, category: &str, message: &str) {
        if self.debug_enabled {
            self.write("DEBUG", category, message, None);
        }
    }

    pub fn log_save_parse(
        &self,
        file_path: &str,
        file_size: usize,
        game_info: &Value,
        result: Option<&[Value]>,
        error: Option<&str>,
    ) {
        let pokemon: Vec<Value> = result
            .map(|team| {
                team.iter()
                    .map(|p| {
                        json!({
                            "species": p.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0),
                            "nickname": p.get("nickname").and_then(|v| v.as_str()).unwrap_or(""),
                            "level": p.get("level").and_then(|v| v.as_i64()).unwrap_or(0),
                            "shiny": p.get("isShiny").and_then(|v| v.as_bool()).unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let entry = json!({
            "event": "save_parse",
            "savePath": file_path,
            "saveSize": file_size,
            "gameInfo": game_info,
            "result": {
                "generation": game_info.get("generation").cloned().unwrap_or(Value::Null),
                "pokemonCount": pokemon.len(),
                "pokemon": pokemon,
            },
            "error": error,
            "timestamp": timestamp(),
        });
        let msg = format!(
            "Parsed {} Pokemon from {}",
            pokemon.len(),
            Path::new(file_path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| file_path.to_string())
        );
        self.write("INFO", "SaveParse", &msg, Some(&entry));
    }

    pub fn log_pkhex_result(
        &self,
        file_path: &str,
        file_size: usize,
        game_info: &Value,
        result: Option<&Value>,
        error: Option<&str>,
    ) {
        let entry = json!({
            "event": "pkhex_result",
            "savePath": file_path,
            "saveSize": file_size,
            "gameVersion": game_info.get("version"),
            "gameGeneration": game_info.get("generation"),
            "pkhexGame": result.and_then(|r| r.get("game")),
            "pkhexGeneration": result.and_then(|r| r.get("generation")),
            "pkhexPartyCount": result.and_then(|r| r.get("partyCount")),
            "pkhexPokemonCount": result.and_then(|r| r.get("pokemon")).and_then(|p| p.as_array()).map(|a| a.len()).unwrap_or(0),
            "pkhexError": error,
            "timestamp": timestamp(),
        });
        let msg = match error {
            Some(e) => e.to_string(),
            None => format!(
                "PKHeX returned {} Pokemon",
                result
                    .and_then(|r| r.get("pokemon"))
                    .and_then(|p| p.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0)
            ),
        };
        let level = if error.is_some() { "ERROR" } else { "INFO" };
        self.write(level, "PKHeX", &msg, Some(&entry));
    }

    pub fn log_native_parser_result(
        &self,
        file_path: &str,
        file_size: usize,
        game_info: &Value,
        team_len: usize,
        error: Option<&str>,
    ) {
        let entry = json!({
            "event": "native_parser_result",
            "savePath": file_path,
            "saveSize": file_size,
            "gameVersion": game_info.get("version"),
            "gameGeneration": game_info.get("generation"),
            "teamLength": team_len,
            "error": error,
            "timestamp": timestamp(),
        });
        let msg = match error {
            Some(e) => e.to_string(),
            None => format!("Native parser returned {} Pokemon", team_len),
        };
        let level = if error.is_some() { "ERROR" } else { "INFO" };
        self.write(level, "NativeParser", &msg, Some(&entry));
    }

    pub fn get_export_data(&self) -> Value {
        let dir = &self.log_dir;
        let mut files = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.ends_with(".log") || name.ends_with(".jsonl") {
                    let fp = entry.path();
                    if let Ok(stat) = fs::metadata(&fp) {
                        files.push(json!({
                            "name": name,
                            "path": fp.to_string_lossy(),
                            "size": stat.len(),
                            "modified": chrono::DateTime::<chrono::Utc>::from(stat.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH)).to_rfc3339(),
                        }));
                    }
                }
            }
        }
        let total: u64 = files.iter().filter_map(|f| f.get("size").and_then(|s| s.as_u64())).sum();
        let meta = self.session_meta.lock().unwrap().clone();
        json!({
            "sessionMeta": meta,
            "logDir": dir.to_string_lossy(),
            "files": files,
            "totalSize": total,
        })
    }

    pub fn read_log_content(&self, filename: &str) -> Option<String> {
        // Prevent path traversal: only plain filenames inside log_dir
        if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
            return None;
        }
        fs::read_to_string(self.log_dir.join(filename)).ok()
    }

    pub fn read_recent_jsonl(&self, lines: usize) -> Vec<Value> {
        let date = today();
        let p = self.log_dir.join(format!("nuzlocke-{}.jsonl", date));
        let content = match fs::read_to_string(p) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let all: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
        let start = all.len().saturating_sub(lines);
        all[start..]
            .iter()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap();
        let date = today();
        let _ = fs::write(self.log_dir.join(format!("nuzlocke-{}.log", date)), "");
        let _ = fs::write(self.log_dir.join(format!("nuzlocke-{}.jsonl", date)), "");
        inner.log_file = None;
        inner.jsonl_file = None;
    }

    pub fn flush(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some((_, ref mut w)) = inner.log_file {
            let _ = w.flush();
        }
        if let Some((_, ref mut w)) = inner.jsonl_file {
            let _ = w.flush();
        }
    }
}

fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    }
}

fn os_version() -> String {
    std::env::var("OS").unwrap_or_else(|_| String::from("."))
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}
