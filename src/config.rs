//! 配置文件读写。config.json 由人编辑，mitt-state.json 由程序写。

use crate::model::{AppConfig, AppState, WindowState};
use std::path::{Path, PathBuf};

pub fn app_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    app_dir().join("config.json")
}

pub fn state_path() -> PathBuf {
    app_dir().join("mitt-state.json")
}

pub fn window_state_path() -> PathBuf {
    app_dir().join("window-state.json")
}

pub fn load_window_state() -> WindowState {
    let path = window_state_path();
    if !path.exists() {
        return WindowState::default();
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => WindowState::default(),
    }
}

pub fn save_window_state(state: &WindowState) {
    let text = serde_json::to_string_pretty(state).unwrap_or_default();
    let _ = atomic_write(&window_state_path(), text.as_bytes());
}

pub fn load_config() -> AppConfig {
    let path = config_path();
    if !path.exists() {
        let cfg = AppConfig::default();
        let _ = save_config(&cfg);
        return cfg;
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("config.json 解析失败，使用默认配置: {e}");
                AppConfig::default()
            }
        },
        Err(e) => {
            eprintln!("config.json 读取失败: {e}");
            AppConfig::default()
        }
    }
}

pub fn save_config(cfg: &AppConfig) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(cfg).unwrap_or_default();
    atomic_write(&config_path(), text.as_bytes())
}

pub fn load_state() -> AppState {
    let path = state_path();
    if !path.exists() {
        return AppState::default();
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => AppState::default(),
    }
}

pub fn save_state(state: &AppState) {
    let _ = save_state_ref(state);
}

/// 已在锁内持有 &AppState 时使用（避免调用方持锁时拿不到所有权）。
pub fn save_state_ref(state: &AppState) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(state).unwrap_or_default();
    atomic_write(&state_path(), text.as_bytes())
}

/// 先写临时文件再原子替换，避免中途退出留下半个 JSON。
fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}
