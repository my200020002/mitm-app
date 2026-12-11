//! 配置文件读写。config.json 存用户配置与界面偏好，mitt-state.json 由程序写运行统计。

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

/// 一次性迁移：旧版本把窗口状态存在独立的 window-state.json。
/// 若存在且 config.json 尚无窗口偏好（仍是默认值），读入并写回 config.json，然后删除旧文件。
fn migrate_window_state(cfg: &mut AppConfig) {
    let old = app_dir().join("window-state.json");
    if !old.exists() {
        return;
    }
    if cfg.ui.window != WindowState::default() {
        // config.json 里已有非默认窗口偏好，以它为准，仅清理旧文件。
        let _ = std::fs::remove_file(&old);
        return;
    }
    if let Ok(text) = std::fs::read_to_string(&old) {
        if let Ok(ws) = serde_json::from_str::<WindowState>(&text) {
            if ws != WindowState::default() {
                cfg.ui.window = ws;
                let _ = save_config(cfg);
            }
        }
    }
    let _ = std::fs::remove_file(&old);
}

/// 一次性迁移：旧版每条规则的 save.original_name(bool)。
/// true → `<filename>.<ext>`（原行为）；false → `img_<hash>.<ext>`。
fn migrate_name_template(cfg: &mut AppConfig, text: &str) {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(text) else {
        return;
    };
    let Some(rules) = root.get("rules").and_then(|v| v.as_array()) else {
        return;
    };
    for (rule, rv) in cfg.rules.iter_mut().zip(rules.iter()) {
        let Some(orig) = rv
            .get("save")
            .and_then(|s| s.get("original_name"))
            .and_then(|v| v.as_bool())
        else {
            continue;
        };
        if orig {
            rule.save.name_template = String::from("<filename>.<ext>");
        } else {
            rule.save.name_template = String::from("img_<hash>.<ext>");
        }
    }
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
            Ok(mut cfg) => {
                migrate_window_state(&mut cfg);
                migrate_name_template(&mut cfg, &text);
                cfg
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppConfig, Rule};

    #[test]
    fn migrate_legacy_original_name() {
        let old = r#"{
            "rules": [
                { "save": { "original_name": true } },
                { "save": { "original_name": false } }
            ]
        }"#;
        let mut cfg = AppConfig {
            rules: vec![Rule::default(), Rule::default()],
            ..AppConfig::default()
        };
        migrate_name_template(&mut cfg, old);
        assert_eq!(cfg.rules[0].save.name_template, "<filename>.<ext>");
        assert_eq!(cfg.rules[1].save.name_template, "img_<hash>.<ext>");
    }

    #[test]
    fn migrate_ignores_new_schema() {
        let now = r#"{ "rules": [ { "save": { "name_template": "<year>/<filename>.<ext>" } } ] }"#;
        let mut cfg = AppConfig {
            rules: vec![Rule::default()],
            ..AppConfig::default()
        };
        cfg.rules[0].save.name_template = "<year>/<filename>.<ext>".into();
        migrate_name_template(&mut cfg, now);
        assert_eq!(cfg.rules[0].save.name_template, "<year>/<filename>.<ext>");
    }
}
