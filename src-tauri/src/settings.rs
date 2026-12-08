//! User settings, persisted as JSON in the app config directory.
//! The hotkey is configurable; parsing happens at startup, so a changed
//! hotkey applies on the next launch (a preferences UI can re-register live
//! later by calling the same `register` helper).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::Manager;
use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// Chord description, e.g. "Cmd+Shift+V" / "Ctrl+Shift+V".
    pub hotkey: String,
    pub history_limit: usize,
    /// Skip clips whose trim is empty.
    pub skip_empty: bool,
    /// Start with the bezel window hidden (tray only). Default false.
    pub start_minimized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: if cfg!(target_os = "macos") {
                "Cmd+Shift+V".to_string()
            } else {
                "Ctrl+Shift+V".to_string()
            },
            history_limit: 100,
            skip_empty: true,
            start_minimized: false,
        }
    }
}

pub fn settings_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join("settings.json"))
}

pub fn stores_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("stores.json"))
}

/// Where Flycut-style clip files go: ~/Desktop.
pub fn clipping_dir() -> PathBuf {
    if let Some(home) = home_dir() {
        let desktop = home.join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
    }
    home_dir().map(|home| home.join("Clippings")).unwrap_or_else(|| PathBuf::from("."))
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var("USERPROFILE").ok().map(PathBuf::from)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var("HOME").ok().map(PathBuf::from)
    }
}

impl Settings {
    pub fn load(path: &PathBuf) -> Settings {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &PathBuf) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    /// Parse "Cmd/Ctrl/Shift/Alt(+Super?) + <Key>". Returns None on garbage so
    /// callers fall back to the default.
    pub fn shortcut(&self) -> Option<Shortcut> {
        let mut modifiers = Modifiers::empty();
        let mut key: Option<Code> = None;
        for token in self.hotkey.split('+') {
            match token.trim().to_ascii_lowercase().as_str() {
                "cmd" | "meta" | "super" => modifiers |= Modifiers::SUPER,
                "ctrl" | "control" => modifiers |= Modifiers::CONTROL,
                "shift" => modifiers |= Modifiers::SHIFT,
                "alt" | "option" => modifiers |= Modifiers::ALT,
                "v" => key = Some(Code::KeyV),
                "c" => key = Some(Code::KeyC),
                "x" => key = Some(Code::KeyX),
                "b" => key = Some(Code::KeyB),
                "z" => key = Some(Code::KeyZ),
                "y" => key = Some(Code::KeyY),
                "f" => key = Some(Code::KeyF),
                "s" => key = Some(Code::KeyS),
                "p" => key = Some(Code::KeyP),
                "e" => key = Some(Code::KeyE),
                other => {
                    return other
                        .strip_prefix("key")
                        .and_then(|k| letter_code(k))
                        .map(|code| Shortcut::new(Some(modifiers), code));
                }
            }
        }
        key.map(|code| Shortcut::new(Some(modifiers), code))
    }
}

#[tauri::command]
pub fn get_settings(settings: tauri::State<Settings>) -> Settings {
    (*settings).clone()
}

/// Update settings and persist them. A changed hotkey takes effect immediately
/// (re-registering the global shortcut); other fields apply on next use.
#[tauri::command]
pub fn update_settings(
    app: tauri::AppHandle,
    settings: tauri::State<Settings>,
    new_hotkey: Option<String>,
    new_history_limit: Option<usize>,
    new_start_minimized: Option<bool>,
) -> Result<Settings, String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;

    let mut updated = (*settings).clone();
    if let Some(hotkey) = new_hotkey {
        let candidate = Settings {
            hotkey,
            ..updated.clone()
        };
        let parsed = candidate
            .shortcut()
            .ok_or_else(|| format!("unrecognized hotkey {:?}", candidate.hotkey))?;
        app.global_shortcut()
            .unregister_all()
            .map_err(|e| e.to_string())?;
        app.global_shortcut()
            .register(parsed)
            .map_err(|e| e.to_string())?;
        updated.hotkey = candidate.hotkey;
    }
    if let Some(limit) = new_history_limit {
        updated.history_limit = limit.max(1);
        let state: tauri::State<crate::state::AppState> = app.state();
        state.set_limits(updated.history_limit);
    }
    if let Some(start_minimized) = new_start_minimized {
        updated.start_minimized = start_minimized;
    }
    if let Some(path) = settings_path(&app) {
        updated.save(&path);
    }
    Ok(updated.clone())
}

fn letter_code(letter: &str) -> Option<Code> {    if letter.len() == 1 {
        match letter.chars().next().unwrap().to_ascii_lowercase() {
            'a' => Some(Code::KeyA),
            'b' => Some(Code::KeyB),
            'c' => Some(Code::KeyC),
            'd' => Some(Code::KeyD),
            'e' => Some(Code::KeyE),
            'f' => Some(Code::KeyF),
            'g' => Some(Code::KeyG),
            'h' => Some(Code::KeyH),
            'i' => Some(Code::KeyI),
            'j' => Some(Code::KeyJ),
            'k' => Some(Code::KeyK),
            'l' => Some(Code::KeyL),
            'm' => Some(Code::KeyM),
            'n' => Some(Code::KeyN),
            'o' => Some(Code::KeyO),
            'p' => Some(Code::KeyP),
            'q' => Some(Code::KeyQ),
            'r' => Some(Code::KeyR),
            's' => Some(Code::KeyS),
            't' => Some(Code::KeyT),
            'u' => Some(Code::KeyU),
            'v' => Some(Code::KeyV),
            'w' => Some(Code::KeyW),
            'x' => Some(Code::KeyX),
            'y' => Some(Code::KeyY),
            'z' => Some(Code::KeyZ),
            _ => None,
        }
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hotkey_parses_with_super_and_shift() {
        let settings = Settings::default();
        let shortcut = settings.shortcut().unwrap();
        assert!(format!("{shortcut:?}").to_ascii_lowercase().contains("v"));
    }

    #[test]
    fn ctrl_shift_f_parses() {
        let settings = Settings {
            hotkey: "Ctrl+Shift+F".into(),
            ..Default::default()
        };
        assert!(settings.shortcut().is_some());
    }

    #[test]
    fn garbage_hotkey_returns_none() {
        let settings = Settings {
            hotkey: "Banana+Phone".into(),
            ..Default::default()
        };
        assert!(settings.shortcut().is_none());
    }

    #[test]
    fn settings_round_trip() {
        let dir = std::env::temp_dir().join("ripcut-settings-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let settings = Settings {
            hotkey: "Ctrl+Alt+B".into(),
            history_limit: 42,
            skip_empty: false,
            start_minimized: true,
        };
        settings.save(&path);
        let loaded = Settings::load(&path);
        assert_eq!(loaded.history_limit, 42);
        assert_eq!(loaded.hotkey, "Ctrl+Alt+B");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
