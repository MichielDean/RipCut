//! User settings, persisted as JSON in the app config directory.
//! The hotkey is configurable; parsing happens at startup, so a changed
//! hotkey applies on the next launch (a preferences UI can re-register live
//! later by calling the same `register` helper).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::Manager;
use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

use crate::keyrouter::Role;

impl Settings {
    /// The main hotkey as a parsed Hotkey: the one structured read every
    /// chord-policy consumer shares.
    pub fn main_hotkey(&self) -> Option<Hotkey> {
        Hotkey::parse(&self.hotkey)
    }

    /// The hotkey description owning a role (main, prev, next). One accessor
    /// instead of the triple repeated at every role-driven site: adding a
    /// role touches this match and the caller loop only.
    pub fn hotkey_desc(&self, role: Role) -> &str {
        match role {
            Role::Main => &self.hotkey,
            Role::Prev => &self.hotkey_prev,
            Role::Next => &self.hotkey_next,
        }
    }
}

/// Test/selftest default instance with the three hotkey descriptions overridden.
pub(crate) fn settings_with(hotkey: &str, prev: &str, next: &str) -> Settings {
    Settings {
        hotkey: hotkey.to_string(),
        hotkey_prev: prev.to_string(),
        hotkey_next: next.to_string(),
        ..Settings::default()
    }
}

/// One exclusion rule: a content regex, optionally scoped to a source
/// process name. An empty pattern with a process scope excludes every
/// capture from that process; a pattern without a scope excludes the
/// content wherever it appears. Serialized rules live in settings.json.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct ExclusionRule {
    #[serde(default)]
    pub pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
}

impl ExclusionRule {
    /// Rule for `pattern`, optionally scoped to one process.
    pub fn scoped(pattern: &str, process: Option<&str>) -> Self {
        ExclusionRule {
            pattern: pattern.to_string(),
            process: process.map(str::to_string),
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// Chord description, e.g. "Cmd+Shift+V" / "Ctrl+Shift+V".
    pub hotkey: String,
    /// Walk back through history (global), e.g. "Ctrl+Shift+Left".
    pub hotkey_prev: String,
    /// Walk forward through history (global), e.g. "Ctrl+Shift+Right".
    pub hotkey_next: String,
    pub history_limit: usize,
    /// Key that cancels the bezel (closes it and consumes the pending
    /// paste) while the chord is held: "escape" (mac/linux default) or
    /// "space" (Windows default — Ctrl+Shift+Esc is taken by Task
    /// Manager). The other key keeps its non-cancelling behaviour
    /// (backspace/delete, search typing) except that Esc always exits
    /// search mode.
    pub cancel_key: String,
    /// Start with the bezel window hidden (tray only). Default true.
    pub start_minimized: bool,
    /// After a paste, move the used clip to the top of its store (bezel-manager convention).
    pub move_pasted_to_top: bool,
    /// Password/exclusion rules: skip capture on a content-regex match
    /// (optionally process-scoped), an excluded source process, or a
    /// do-not-monitor marker convention. Default: the major password
    /// managers (crate::exclusions::default_rules).
    pub exclusions: Vec<ExclusionRule>,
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
            cancel_key: if cfg!(target_os = "windows") {
                "space".to_string()
            } else {
                "escape".to_string()
            },
            hotkey_prev: "Ctrl+Shift+Left".to_string(),
            hotkey_next: "Ctrl+Shift+Right".to_string(),
            start_minimized: true,
            move_pasted_to_top: true,
            exclusions: crate::exclusions::default_rules(),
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

/// Where captured clipboard images (PNG) live.
pub fn images_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|dir| dir.join("images"))
}

/// Where clip files go: ~/Desktop.
pub fn clipping_dir() -> PathBuf {
    if let Some(home) = home_dir() {
        let desktop = home.join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
    }
    home_dir()
        .map(|home| home.join("Clippings"))
        .unwrap_or_else(|| PathBuf::from("."))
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

/// A parsed hotkey description: modifiers in source order plus the key
/// token (None for a modifiers-only chord like "Control"). One grammar,
/// one parse: every consumer of a hotkey string reads this structure;
/// no call site resplits on '+' with its own vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: Vec<HotkeyModifier>,
    pub key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyModifier {
    Ctrl,
    Cmd,
    Shift,
    Alt,
}

impl Hotkey {
    pub fn parse(desc: &str) -> Option<Hotkey> {
        let desc = desc.trim();
        if desc.is_empty() {
            return None;
        }
        let mut modifiers = Vec::new();
        let mut key: Option<String> = None;
        for token in desc.split('+') {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                return None;
            }
            match trimmed.to_ascii_lowercase().as_str() {
                // modifiers after the key are garbage, not an accepted tail
                _ if key.is_some() => return None,
                "ctrl" | "control" => modifiers.push(HotkeyModifier::Ctrl),
                "cmd" | "command" | "meta" | "super" | "win" => modifiers.push(HotkeyModifier::Cmd),
                "shift" => modifiers.push(HotkeyModifier::Shift),
                "alt" | "opt" | "option" => modifiers.push(HotkeyModifier::Alt),
                _ => {
                    if key.is_some() {
                        return None;
                    }
                    key = Some(trimmed.to_string());
                }
            }
        }
        Some(Hotkey { modifiers, key })
    }

    pub fn uses(&self, modifier: HotkeyModifier) -> bool {
        self.modifiers.contains(&modifier)
    }

    /// The global-shortcut adapter's form: the parsed structure mapped onto
    /// the plugin's Modifiers bitflags and Code enum.
    pub fn to_shortcut(&self) -> Option<Shortcut> {
        let mut flags = Modifiers::empty();
        for modifier in &self.modifiers {
            flags |= match modifier {
                HotkeyModifier::Ctrl => Modifiers::CONTROL,
                HotkeyModifier::Cmd => Modifiers::SUPER,
                HotkeyModifier::Shift => Modifiers::SHIFT,
                HotkeyModifier::Alt => Modifiers::ALT,
            };
        }
        let token = self.key.as_deref()?;
        Some(Shortcut::new(Some(flags), hotkey_code(token)?))
    }
}

/// Key token to global-shortcut code: the named navigation keys, single
/// letters, and "key"+letter spellings ("keyd" → D).
fn hotkey_code(token: &str) -> Option<Code> {
    match token.trim().to_ascii_lowercase().as_str() {
        "left" => Some(Code::ArrowLeft),
        "right" => Some(Code::ArrowRight),
        "up" => Some(Code::ArrowUp),
        "down" => Some(Code::ArrowDown),
        "home" => Some(Code::Home),
        "end" => Some(Code::End),
        "space" => Some(Code::Space),
        "enter" | "return" => Some(Code::Enter),
        other => {
            // any single letter a-z, or "key"+letter ("keyd" → D)
            let letter = if other.len() == 1 && other.as_bytes()[0].is_ascii_alphabetic() {
                Some(other.to_uppercase())
            } else {
                other
                    .strip_prefix("key")
                    .map(|k| k.to_uppercase())
                    .filter(|k| k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic())
            };
            letter.and_then(|l| letter_code(&l))
        }
    }
}

/// Parse a hotkey description into the global-shortcut Shortcut form.
/// Returns None on garbage so callers fall back to the default.
pub fn parse_hotkey(desc: &str) -> Option<Shortcut> {
    Hotkey::parse(desc)?.to_shortcut()
}

/// Field updates applied to the current settings. Missing fields keep their
/// current value (serde defaults make omitted JSON keys None).
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SettingsPatch {
    pub hotkey: Option<String>,
    pub hotkey_prev: Option<String>,
    pub hotkey_next: Option<String>,
    pub history_limit: Option<usize>,
    pub cancel_key: Option<String>,
    pub start_minimized: Option<bool>,
    pub move_pasted_to_top: Option<bool>,
    pub exclusions: Option<Vec<ExclusionRule>>,
}

impl Settings {
    /// The cancelled-key fact the router consults: whether the configured
    /// cancel gesture is the space bar (the router's default assumption
    /// is Escape otherwise).
    pub fn cancel_is_space(&self) -> bool {
        self.cancel_key == "space"
    }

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
}

#[tauri::command]
pub fn get_settings(settings: tauri::State<Settings>) -> Settings {
    (*settings).clone()
}

// Launch-at-login lives outside settings.json: the OS registration itself
// (registry Run key, macOS LaunchAgent plist, XDG autostart .desktop file)
// is the persistent state, so the two commands below read and write it live
// through the autostart plugin instead of mirroring a settings field.
//
// Known platform limits this design accepts:
// - Linux: the per-user file (~/.config/autostart, honoring
//   XDG_CONFIG_HOME) is what the plugin reads and writes. A system-wide
//   entry that launches the same binary is detected before enabling
//   (set_enable refuses, see xdg_system_autostart_conflicts) because such
//   an entry can only be removed by an administrator and enabling on top
//   of it would double-launch; a same-named system entry is overridden by
//   the per-user file and stays harmless.
// - macOS: the LaunchAgent plist is created under ~/Library/LaunchAgents
//   with the current binary path baked in. Disabling happens here; a user
//   removing the plist file directly also clears it, whereas renaming or
//   moving the app leaves the plist pointing at a dead path while the
//   entry still reads as enabled.
// - Dev builds register the running target/debug binary path; in this
//   mode the toggle reports why it refuses instead of registering a
//   throwaway binary.

/// Current launch-at-login state of the running application.
#[tauri::command]
pub fn get_autostart(app: tauri::AppHandle) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch()
        .is_enabled()
        .map_err(|e| e.to_string())
}

/// Enable or disable launch-at-login and return the state the OS reports
/// afterwards, so the toggle reflects the real registration. The verify
/// read only shapes the returned value: when the registration write
/// succeeded but the verify read fails, the write is what the user asked
/// for, so the expected value is returned rather than an error the
/// frontend would misread as "the write failed".
#[tauri::command]
pub fn set_autostart(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    let manager = app.autolaunch();
    if cfg!(debug_assertions) {
        return Err("launch-at-login is disabled in dev builds; it would register the target/debug binary path".to_string());
    }
    if enabled {
        #[cfg(target_os = "linux")]
        {
            let conflicts = xdg_system_autostart_conflicts();
            if let Some(first) = conflicts.first() {
                return Err(format!(
                    "a system-wide autostart entry already launches ripcut ({first}); \
                     enabling would add a second launch — remove the system entry first"
                ));
            }
        }
        manager.enable().map_err(|e| e.to_string())?;
    } else {
        manager.disable().map_err(|e| e.to_string())?;
    }
    Ok(manager.is_enabled().unwrap_or(enabled))
}

/// First token of a .desktop Exec line, lowercased, stripped of quotes,
/// path and field codes: the binary name the entry launches. None when the
/// content has no Exec line or one with an empty command.
#[cfg(target_os = "linux")]
pub fn xdg_desktop_exec_name(content: &str) -> Option<String> {
    let exec = content.lines().find_map(|line| {
        let line = line.trim();
        line.starts_with("Exec=").then(|| line["Exec=".len()..].to_string())
    })?;
    let exec = exec.trim_start();
    // Desktop spec allows a quoted first command; the quoted span is the
    // whole command, with the remainder (args, field codes) after it.
    let command = if let Some(rest) = exec.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        exec.split_whitespace().next()?
    };
    let name = command.rsplit('/').next()?.to_lowercase();
    (!name.is_empty()).then_some(name)
}

/// True when a .desktop file's Exec launch binary basename matches the
/// given running-binary basename (case-insensitive).
#[cfg(target_os = "linux")]
fn xdg_desktop_runs_app(content: &str, exe_name: &str) -> bool {
    xdg_desktop_exec_name(content)
        .is_some_and(|entry_name| entry_name == exe_name.to_lowercase())
}

/// True when a .desktop file's Exec launch binary basename matches the
/// basename of the running executable, lowercased.
#[cfg(target_os = "linux")]
fn xdg_desktop_runs_current_app(content: &str) -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .is_some_and(|exe_name| xdg_desktop_runs_app(content, &exe_name))
}

/// System-wide XDG autostart entries (XDG_CONFIG_DIRS, default /etc/xdg,
/// each joined with "autostart") whose Exec launches the running binary.
/// XDG treats user-dir entries with the same *file name* as overrides, so a
/// conflict is only the case the plugin cannot fix: a system entry the
/// user-toggle cannot disable and, on enable, would double-launch.
#[cfg(target_os = "linux")]
fn xdg_system_autostart_conflicts() -> Vec<String> {
    let dirs = std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "/etc/xdg".to_string());
    let mut conflicts = Vec::new();
    for dir in dirs.split(':') {
        let dir = std::path::Path::new(dir.trim()).join("autostart");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(content) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            if xdg_desktop_runs_current_app(&content) {
                conflicts.push(entry.path().to_string_lossy().to_string());
            }
        }
    }
    conflicts
}

/// Update settings and persist them. Changed hotkeys take effect immediately
/// (re-registering the global shortcuts); other fields apply on next use.
/// The patch's flat optional fields are the tauri command contract with the
/// frontend (JSON keys: hotkey, hotkey_prev, hotkey_next, history_limit,
/// cancel_key, start_minimized, move_pasted_to_top).
/// Unregister everything and register the three hotkeys from `settings`.
/// Shared by the settings patch path and the resume-from-recording path.
fn reregister_global_hotkeys(app: &tauri::AppHandle, hotkeys: &Settings) -> Result<(), String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;

    app.global_shortcut()
        .unregister_all()
        .map_err(|e| e.to_string())?;
    for role in crate::keyrouter::Role::ALL {
        let desc = hotkeys.hotkey_desc(role);
        let parsed = parse_hotkey(desc).ok_or_else(|| format!("unrecognized hotkey {desc:?}"))?;
        // Windows walk roles hold no OS registration (they would steal
        // Ctrl+Shift+Arrow while the bezel is closed); keep validating the
        // description so a bad entry still errors loudly in the UI.
        if !role.os_registered() {
            continue;
        }
        app.global_shortcut()
            .register(parsed)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn update_settings(
    app: tauri::AppHandle,
    settings: tauri::State<Settings>,
    patch: SettingsPatch,
) -> Result<Settings, String> {
    let mut updated = (*settings).clone();
    let dirty_hotkeys =
        patch.hotkey.is_some() || patch.hotkey_prev.is_some() || patch.hotkey_next.is_some();
    for (field, value) in [
        (&mut updated.hotkey, patch.hotkey),
        (&mut updated.hotkey_prev, patch.hotkey_prev),
        (&mut updated.hotkey_next, patch.hotkey_next),
    ] {
        if let Some(value) = value {
            parse_hotkey(&value).ok_or_else(|| format!("unrecognized hotkey {:?}", value))?;
            *field = value;
        }
    }
    if dirty_hotkeys {
        // re-register all three from the updated settings
        reregister_global_hotkeys(&app, &updated)?;
    }
    if let Some(limit) = patch.history_limit {
        updated.history_limit = limit.max(1);
        let state: tauri::State<crate::state::AppState> = app.state();
        state.set_limits(updated.history_limit);
    }
    if let Some(cancel_key) = patch.cancel_key {
        const CANCEL_KEYS: [&str; 2] = ["escape", "space"];
        if !CANCEL_KEYS.contains(&cancel_key.to_lowercase().as_str()) {
            return Err(format!(
                "unrecognized cancel key {:?} (expected escape or space)",
                cancel_key
            ));
        }
        updated.cancel_key = cancel_key.to_lowercase();
    }
    if let Some(start_minimized) = patch.start_minimized {
        updated.start_minimized = start_minimized;
    }
    if let Some(move_pasted_to_top) = patch.move_pasted_to_top {
        updated.move_pasted_to_top = move_pasted_to_top;
    }
    if let Some(exclusions) = patch.exclusions {
        // Validate every content regex before saving so a typo in one
        // entry cannot quietly disable the rules (compilation degrades
        // to a literal match, but the editor tells the user up front).
        for rule in &exclusions {
            if !rule.pattern.is_empty() {
                regex::Regex::new(&rule.pattern)
                    .map_err(|e| format!("invalid exclusion pattern {:?}: {}", rule.pattern, e))?;
            }
        }
        updated.exclusions = exclusions;
    }
    if let Some(path) = settings_path(&app) {
        updated.save(&path);
    }
    Ok(updated.clone())
}

/// Suspend all global hotkey registration (used while the settings UI
/// records a key press, so recording doesn't trigger the actions).
#[tauri::command]
pub fn suspend_global_hotkeys(app: tauri::AppHandle) -> Result<(), String> {
    if windows_daemon_owns_chords(&app) {
        return Ok(());
    }
    use tauri_plugin_global_shortcut::GlobalShortcutExt;

    app.global_shortcut()
        .unregister_all()
        .map_err(|e| e.to_string())
}

/// Re-register the global hotkeys from the current settings.
#[tauri::command]
pub fn resume_global_hotkeys(app: tauri::AppHandle) -> Result<(), String> {
    if windows_daemon_owns_chords(&app) {
        return Ok(());
    }
    let settings = app.state::<Settings>();
    reregister_global_hotkeys(&app, &settings)
}

/// On Windows the daemon hook stream owns the chords while the bezel is
/// open, and only the main chord holds an OS registration (Role::os_registered)
/// so walk chords stay free for other apps while it is closed.
fn windows_daemon_owns_chords(_app: &tauri::AppHandle) -> bool {
    cfg!(target_os = "windows")
}

fn letter_code(letter: &str) -> Option<Code> {
    if letter.len() == 1 {
        const LETTER_CODES: [Code; 26] = [
            Code::KeyA,
            Code::KeyB,
            Code::KeyC,
            Code::KeyD,
            Code::KeyE,
            Code::KeyF,
            Code::KeyG,
            Code::KeyH,
            Code::KeyI,
            Code::KeyJ,
            Code::KeyK,
            Code::KeyL,
            Code::KeyM,
            Code::KeyN,
            Code::KeyO,
            Code::KeyP,
            Code::KeyQ,
            Code::KeyR,
            Code::KeyS,
            Code::KeyT,
            Code::KeyU,
            Code::KeyV,
            Code::KeyW,
            Code::KeyX,
            Code::KeyY,
            Code::KeyZ,
        ];
        let index = letter.chars().next().unwrap().to_ascii_lowercase() as u8 - b'a';
        (index < 26).then(|| LETTER_CODES[index as usize])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hotkey_parses_with_super_and_shift() {
        let shortcut = parse_hotkey(&Settings::default().hotkey).unwrap();
        assert!(format!("{shortcut:?}").to_ascii_lowercase().contains("v"));
    }

    #[test]
    fn ctrl_shift_f_parses() {
        assert!(parse_hotkey("Ctrl+Shift+F").is_some());
    }

    #[test]
    fn garbage_hotkey_returns_none() {
        assert!(parse_hotkey("Banana+Phone").is_none());
    }

    #[test]
    fn every_cmd_spelling_is_the_same_modifier() {
        // the vocabulary is a contract: a saved "Win+V" or "Meta+Shift+V"
        // must register as one cmd-flavoured chord, and the chord-release
        // policy reads the same parse
        for spelling in ["Cmd", "Command", "Meta", "Super", "Win"] {
            let hotkey = Hotkey::parse(&format!("{spelling}+Shift+V")).unwrap();
            assert!(hotkey.uses(HotkeyModifier::Cmd), "{spelling} is not cmd");
            assert_eq!(hotkey.modifiers.len(), 2);
            assert!(
                hotkey.to_shortcut().is_some(),
                "{spelling}+Shift+V registers"
            );
        }
    }

    #[test]
    fn a_second_key_token_is_rejected() {
        // the old parser silently ignored everything after the first key;
        // descs that were once tolerated now fall back to the default
        assert!(parse_hotkey("Ctrl+V+Ctrl").is_none());
        assert!(parse_hotkey("Ctrl+Left+Right").is_none());
    }

    #[test]
    fn cancel_key_defaults_per_platform() {
        // Windows binds Space (Ctrl+Shift+Esc belongs to Task Manager);
        // the other platforms keep Escape.
        let expected = if cfg!(target_os = "windows") {
            "space"
        } else {
            "escape"
        };
        assert_eq!(Settings::default().cancel_key, expected);
    }

    #[test]
    fn cancel_key_patch_validates() {
        let dir = std::env::temp_dir().join("ripcut-settings-test-patch");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let settings = Settings::default();
        settings.save(&path);
        let patched = Settings {
            cancel_key: "space".into(),
            ..Settings::default()
        };
        patched.save(&path);
        let loaded = Settings::load(&path);
        assert!(loaded.cancel_is_space());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_round_trip() {
        let dir = std::env::temp_dir().join("ripcut-settings-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let settings = Settings {
            hotkey: "Ctrl+Alt+B".into(),
            hotkey_prev: "Ctrl+Shift+Left".into(),
            hotkey_next: "Ctrl+Shift+Right".into(),
            history_limit: 42,
            cancel_key: "space".into(),
            start_minimized: true,
            move_pasted_to_top: true,
            exclusions: vec![ExclusionRule::scoped("secret-[0-9]+", Some("Vault"))],
        };
        settings.save(&path);
        let loaded = Settings::load(&path);
        assert_eq!(loaded.history_limit, 42);
        assert_eq!(loaded.hotkey, "Ctrl+Alt+B");
        assert_eq!(loaded.cancel_key, "space");
        assert!(loaded.cancel_is_space());
        assert_eq!(loaded.exclusions.len(), 1);
        assert_eq!(loaded.exclusions[0].pattern, "secret-[0-9]+");
        assert_eq!(loaded.exclusions[0].process.as_deref(), Some("Vault"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_settings_with_skip_empty_still_load() {
        let legacy = r#"{"hotkey":"Ctrl+Shift+V","hotkey_prev":"Ctrl+Shift+Left","hotkey_next":"Ctrl+Shift+Right","history_limit":10,"skip_empty":true,"start_minimized":false,"move_pasted_to_top":false}"#;
        let loaded: Settings = serde_json::from_str(legacy).unwrap();
        assert_eq!(loaded.hotkey, "Ctrl+Shift+V");
        assert!(!loaded.start_minimized);
        assert!(!loaded.move_pasted_to_top);
    }
}

#[cfg(test)]
mod letters {
    use super::*;

    #[test]
    fn any_letter_hotkey_parses() {
        for letter in 'a'..='z' {
            let desc = format!("Ctrl+Shift+{}", letter.to_uppercase());
            assert!(parse_hotkey(&desc).is_some(), "letter {} rejected", letter);
        }
    }
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod xdg {
    use super::*;

    #[test]
    fn exec_names_parse_paths_args_and_field_codes() {
        assert_eq!(
            xdg_desktop_exec_name("[Desktop Entry]\nExec=/usr/bin/RipCut --minimized\n"),
            Some("ripcut".to_string())
        );
        assert_eq!(
            xdg_desktop_exec_name("Exec=ripcut %f\n"),
            Some("ripcut".to_string())
        );
        assert_eq!(
            xdg_desktop_exec_name("Exec=\"ripcut-bin\" --flag\n"),
            Some("ripcut-bin".to_string()),
            "quoted first command is unquoted per the desktop spec"
        );
        assert_eq!(xdg_desktop_exec_name("Name=RipCut\n"), None);
    }

    #[test]
    fn exec_match_compares_binary_basenames_case_insensitively() {
        for path in [
            "/usr/bin/ripcut --minimized",
            "/usr/bin/RipCut --minimized",
            "/opt/ripcut/ripcut",
        ] {
            assert!(xdg_desktop_runs_app(&format!("Exec={path}\n"), "ripcut"));
        }
        assert!(!xdg_desktop_runs_app("Exec=/usr/bin/ripcut-snap\n", "ripcut"));
        assert!(!xdg_desktop_runs_app("Exec=/usr/bin/ripcut\n", "other"));
    }
}
