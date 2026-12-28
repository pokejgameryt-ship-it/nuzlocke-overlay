//! Filesystem layout, keeping 100% compatibility with the Electron build:
//! everything lives in %APPDATA%/nuzlocke-overlay (or PORTABLE_EXECUTABLE_DIR).

use std::env;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Paths {
    pub base_dir: PathBuf,
    pub user_data: PathBuf,
    pub app_dir: PathBuf,
    pub sprites_root: PathBuf,
    pub fakemon_dir: PathBuf,
    pub config_file: PathBuf,
    pub settings_file: PathBuf,
    pub logs_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub pkhex_dir: PathBuf,
}

fn non_empty_env(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.trim().is_empty())
}

impl Paths {
    pub fn resolve() -> Self {
        // Test / power-user override: redirect the whole user data dir.
        let override_user_data = non_empty_env("NUZLOCKE_USER_DATA");
        let portable = non_empty_env("PORTABLE_EXECUTABLE_DIR");

        let user_data = if let Some(ud) = override_user_data.clone() {
            PathBuf::from(ud)
        } else if let Some(p) = portable.clone() {
            PathBuf::from(&p)
        } else if let Some(appdata) = non_empty_env("APPDATA") {
            PathBuf::from(appdata).join("nuzlocke-overlay")
        } else if let Some(home) = non_empty_env("HOME") {
            PathBuf::from(home).join(".config").join("nuzlocke-overlay")
        } else {
            PathBuf::from("nuzlocke-overlay")
        };

        let exe_dir = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));

        // BASE_DIR (where config.json lives)
        let base_dir = if let Some(ref p) = portable {
            let exe_dir = PathBuf::from(p);
            if exe_dir != user_data || override_user_data.is_none() {
                if exe_dir.join("Recursos").exists() {
                    exe_dir.clone()
                } else if let Some(parent) = exe_dir.parent() {
                    if parent.join("Recursos").exists() {
                        parent.to_path_buf()
                    } else {
                        exe_dir.clone()
                    }
                } else {
                    exe_dir.clone()
                }
            } else {
                exe_dir
            }
        } else {
            user_data.clone()
        };

        let sprites_root = if let Some(sr) = non_empty_env("NUZLOCKE_SPRITES_ROOT") {
            PathBuf::from(sr)
        } else if let Some(ref p) = portable {
            let exe_dir = PathBuf::from(p);
            let a = exe_dir.join("Recursos").join("Sprites");
            if a.exists() {
                a
            } else if let Some(parent) = exe_dir.parent() {
                let b = parent.join("Recursos").join("Sprites");
                if b.exists() {
                    b
                } else {
                    a
                }
            } else {
                a
            }
        } else {
            let in_user_data = user_data.join("Recursos").join("Sprites");
            if in_user_data.exists() {
                in_user_data
            } else {
                let beside_exe = exe_dir.join("Recursos").join("Sprites");
                if beside_exe.exists() {
                    beside_exe
                } else {
                    in_user_data
                }
            }
        };

        let logs_dir = if let Some(ld) = non_empty_env("NUZLOCKE_LOG_DIR") {
            PathBuf::from(ld)
        } else if let Some(ref p) = portable {
            PathBuf::from(p).join("logs")
        } else {
            user_data.join("logs")
        };

        let fakemon_dir = user_data.join("Fakemon");
        let config_file = base_dir.join("config.json");
        let settings_file = user_data.join("settings.json");
        let cache_dir = user_data.join("cache");
        let pkhex_dir = non_empty_env("LOCALAPPDATA")
            .or_else(|| non_empty_env("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| user_data.clone())
            .join(".nuzlocke-pkhex");

        Paths {
            base_dir,
            user_data,
            app_dir: exe_dir,
            sprites_root,
            fakemon_dir,
            config_file,
            settings_file,
            logs_dir,
            cache_dir,
            pkhex_dir,
        }
    }

    pub fn projects_dir(&self) -> PathBuf {
        self.user_data.join("projects")
    }

    pub fn presets_dir(&self) -> PathBuf {
        self.user_data.join("presets")
    }

    pub fn recursos_dir(&self) -> PathBuf {
        self.user_data.join("Recursos")
    }

    pub fn ensure_dirs(&self) {
        let _ = std::fs::create_dir_all(&self.user_data);
        let _ = std::fs::create_dir_all(self.projects_dir());
        let _ = std::fs::create_dir_all(self.presets_dir());
        let _ = std::fs::create_dir_all(&self.fakemon_dir);
        let _ = std::fs::create_dir_all(&self.cache_dir);
        let _ = std::fs::create_dir_all(&self.logs_dir);
    }

    pub fn path_exists(p: &Path) -> bool {
        p.exists()
    }
}
