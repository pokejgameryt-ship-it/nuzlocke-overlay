//! PKHeX sidecar: runs the existing prebuilt PkHexReader.dll with the .NET 8
//! runtime (`dotnet PkHexReader.dll <snapshot>`), exactly like src/pkhex-reader.js.
//! Improvements: dotnet path is resolved and cached once, DLLs are copied once,
//! and the 30 s timeout really kills the child process (and is cleared on success).

use crate::logger::Logger;
use crate::paths::Paths;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::process::Command;
use tokio::time::{timeout, Duration};

const CODE_VERSION: &str = "5.0";
const DLL_FILES: [&str; 4] = [
    "PkHexReader.dll",
    "PkHexReader.runtimeconfig.json",
    "PkHexReader.deps.json",
    "PKHeX.Core.dll",
];
const PARSE_TIMEOUT_SECS: u64 = 30;

pub struct PkHexSidecar {
    logger: Arc<Logger>,
    paths: Paths,
    dotnet_path: Mutex<Option<Option<String>>>,
    dll_dir: Mutex<Option<PathBuf>>,
}

impl PkHexSidecar {
    pub fn new(logger: Arc<Logger>, paths: Paths) -> Self {
        PkHexSidecar {
            logger,
            paths,
            dotnet_path: Mutex::new(None),
            dll_dir: Mutex::new(None),
        }
    }

    fn find_dotnet_uncached(&self) -> Option<String> {
        let candidates: Vec<PathBuf> = {
            let mut v = Vec::new();
            if let Ok(up) = std::env::var("USERPROFILE") {
                v.push(PathBuf::from(&up).join(".dotnet").join(if cfg!(target_os = "windows") { "dotnet.exe" } else { "dotnet" }));
            }
            if let Ok(la) = std::env::var("LOCALAPPDATA") {
                v.push(PathBuf::from(&la).join(".dotnet").join(if cfg!(target_os = "windows") { "dotnet.exe" } else { "dotnet" }));
            }
            v
        };
        for c in candidates {
            if c.exists() {
                return Some(c.to_string_lossy().to_string());
            }
        }
        // `where dotnet` / `which dotnet`
        let where_cmd = if cfg!(target_os = "windows") { "where" } else { "which" };
        if let Ok(out) = std::process::Command::new(where_cmd).arg("dotnet").output() {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(first) = text.lines().next() {
                let first = first.trim();
                if !first.is_empty() && Path::new(first).exists() {
                    return Some(first.to_string());
                }
            }
        }
        let system = if cfg!(target_os = "windows") {
            "C:\\Program Files\\dotnet\\dotnet.exe"
        } else {
            "/usr/bin/dotnet"
        };
        if Path::new(system).exists() {
            return Some(system.to_string());
        }
        None
    }

    pub fn find_dotnet(&self) -> Option<String> {
        let mut guard = self.dotnet_path.lock().unwrap();
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let found = self.find_dotnet_uncached();
        *guard = Some(found.clone());
        found
    }

    pub fn status(&self) -> Value {
        let dotnet = self.find_dotnet();
        serde_json::json!({
            "available": dotnet.is_some(),
            "path": dotnet,
        })
    }

    fn source_dirs(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = Vec::new();
        // Runtime resource dirs (packaged)
        v.push(self.paths.app_dir.clone());
        if let Ok(exe) = std::env::current_exe() {
            if let Some(d) = exe.parent() {
                v.push(d.to_path_buf());
                v.push(d.join("resources"));
                v.push(d.join("resources").join("pkhex"));
                v.push(d.join("pkhex"));
                if let Some(p) = d.parent() {
                    v.push(p.to_path_buf());
                    v.push(p.join("resources").join("pkhex"));
                }
            }
        }
        // Dev tree: <repo>/resources/pkhex
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        v.push(manifest_dir.join("..").join("resources").join("pkhex"));
        v.push(manifest_dir.join(".."));
        v
    }

    pub fn ensure_dlls(&self) -> PathBuf {
        let mut guard = self.dll_dir.lock().unwrap();
        if let Some(d) = guard.as_ref() {
            return d.clone();
        }
        let target = &self.paths.pkhex_dir;
        let _ = std::fs::create_dir_all(target);
        let sources = self.source_dirs();
        let mut copied = 0usize;
        for file in DLL_FILES {
            let dest = target.join(file);
            let mut need_copy = !dest.exists();
            if !need_copy {
                if let (Ok(dst_meta), Some(src)) = (std::fs::metadata(&dest), sources.iter().map(|d| d.join(file)).find(|p| p.exists())) {
                    if let Ok(src_meta) = std::fs::metadata(&src) {
                        if src_meta.len() != dst_meta.len()
                            || src_meta.modified().ok() > dst_meta.modified().ok()
                        {
                            need_copy = true;
                        }
                    }
                }
            }
            if need_copy {
                if let Some(src) = sources.iter().map(|d| d.join(file)).find(|p| p.exists()) {
                    match std::fs::copy(&src, &dest) {
                        Ok(_) => {
                            copied += 1;
                            self.logger.info(
                                "PkHexReader",
                                &format!("[v{}] Copied {} from {}", CODE_VERSION, file, src.parent().map(|p| p.display().to_string()).unwrap_or_default()),
                            );
                        }
                        Err(e) => self
                            .logger
                            .warn("PkHexReader", &format!("Failed to copy {}: {}", file, e)),
                    }
                } else {
                    self.logger
                        .warn("PkHexReader", &format!("Source not found: {} in any of {} directories", file, sources.len()));
                }
            } else {
                copied += 1;
            }
        }
        self.logger.info(
            "PkHexReader",
            &format!("[v{}] ensureDlls: {}/{} files ready in {}", CODE_VERSION, copied, DLL_FILES.len(), target.display()),
        );
        let result = target.clone();
        *guard = Some(result.clone());
        result
    }

    pub fn find_dll(&self) -> Option<PathBuf> {
        let dir = self.ensure_dlls();
        let fixed = dir.join("PkHexReader.dll");
        if fixed.exists() {
            return Some(fixed);
        }
        for src in self.source_dirs() {
            let p = src.join("PkHexReader.dll");
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    /// Async parse using the .NET sidecar. Returns the JSON object printed by PkHexReader.
    pub async fn parse(&self, file_path: &str) -> Result<Value, String> {
        let dotnet = self.find_dotnet().ok_or_else(|| {
            ".NET 8.0 Runtime no encontrado. PKHeX requiere .NET 8.0 para funcionar.\nDescarga desde: https://dotnet.microsoft.com/en-us/download/dotnet/8.0\nInstala \"Desktop Runtime 8.0.x\" y reinicia la app.".to_string()
        })?;
        let dll = self.find_dll().ok_or_else(|| {
            "PkHexReader.dll no encontrado. Los archivos de PKHeX no se instalaron correctamente.\nReinstala la app o contacta al desarrollador.".to_string()
        })?;
        if !Path::new(file_path).exists() {
            return Err(format!("File not found: {}", file_path));
        }

        self.logger
            .info("PkHexReader", &format!("[v{}] exec: {} {} {}", CODE_VERSION, dotnet, dll.display(), file_path));

        let mut cmd = Command::new(&dotnet);
        cmd.arg(&dll)
            .arg(file_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let child = cmd.spawn().map_err(|e| format!("Failed to spawn dotnet: {}", e))?;

        let output = match timeout(Duration::from_secs(PARSE_TIMEOUT_SECS), child.wait_with_output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => return Err(format!("PkHexReader process error: {}", e)),
            Err(_) => {
                self.logger
                    .error("PkHexReader", &format!("[v{}] TIMEOUT - killing dotnet process", CODE_VERSION));
                return Err("PkHexReader timeout (30s)".to_string());
            }
        };

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if !output.status.success() {
            self.logger
                .error("PkHexReader", &format!("[v{}] EXEC ERROR: {}", CODE_VERSION, output.status));
            if !stderr.is_empty() {
                self.logger
                    .error("PkHexReader", &format!("[v{}] stderr: {}", CODE_VERSION, &stderr.chars().take(1000).collect::<String>()));
            }
            if !stdout.is_empty() {
                self.logger
                    .error("PkHexReader", &format!("[v{}] stdout: {}", CODE_VERSION, &stdout.chars().take(500).collect::<String>()));
            }
            return Err(format!("PKHeX process exited with {}", output.status));
        }

        let raw = stdout.trim();
        self.logger
            .info("PkHexReader", &format!("[v{}] stdout len={}", CODE_VERSION, raw.len()));
        if raw.is_empty() {
            return Err("PkHexReader returned empty output".to_string());
        }
        let result: Value = serde_json::from_str(raw).map_err(|e| {
            format!(
                "Parse error: {}. stdout: {}",
                e,
                &raw.chars().take(500).collect::<String>()
            )
        })?;
        if let Some(err) = result.get("error").and_then(|v| v.as_str()) {
            return Err(err.to_string());
        }
        Ok(result)
    }
}
