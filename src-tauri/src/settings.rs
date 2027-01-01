//! User settings, persisted as JSON in the app config directory.
//! The hotkey is configurable; parsing happens at startup, so a changed
//! hotkey applies on the next launch (a preferences UI can re-register live
//! later by calling the same `register` helper).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::Manager;
use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

use crate::exclusions::ExclusionRules;
use crate::keyrouter::{DictateMode, Role};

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
            Role::Dictate => &self.hotkey_dictate,
            Role::Resend => &self.hotkey_resend,
        }
    }

    /// The dictate hotkey as parseable, "hold"/"toggle", and so on — every
    /// config-read helper in one impl. The dictation endpoint resolves
    /// through dictation::resolve_endpoint (settings first, env fallback).
    /// The remembered capture device: None when unset (system default).
    pub fn dictation_device(&self) -> Option<String> {
        let device = self.dictation_device.trim();
        (!device.is_empty()).then(|| device.to_string())
    }

    /// The dictation latch mode as the router core reads it: an
    /// unrecognized stored value falls back to the donor default (hold).
    pub fn dictation_mode(&self) -> DictateMode {
        DictateMode::parse(&self.dictation_trigger_mode).unwrap_or(DictateMode::Hold)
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

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    /// Chord description, e.g. "Cmd+Shift+V" / "Ctrl+Shift+V".
    pub hotkey: String,
    /// Walk back through history (global), e.g. "Ctrl+Shift+Left".
    pub hotkey_prev: String,
    /// Walk forward through history (global), e.g. "Ctrl+Shift+Right".
    pub hotkey_next: String,
    /// Dictation chord (global, every platform): hold-to-talk or
    /// tap-toggle per `dictation_trigger_mode`. Release (or the toggle
    /// press) transcribes; Esc during a take discards it silently.
    pub hotkey_dictate: String,
    /// Resend-last-dictation chord (#198): re-pastes the last take
    /// through the dictation delivery path. Default empty — an empty or
    /// unset value disables the hotkey entirely (the tray entry stays);
    /// the tray entry carries the resend when no chord is bound.
    /// How the dictation chord nests: "hold" (press to talk, release to
    /// send) or "toggle" (press flips). Default "hold" — the donor
    /// rhythm (Wispr Flow / OpenWispr hold).
    pub dictation_trigger_mode: String,
    /// Where the dictation pill lands: "bottom-center" (default),
    /// "bottom-right", "bottom-left", "top-center", or "center" on the
    /// cursor's monitor. Dragging only moves the pill for the running
    /// take; every take anchors at this placement.
    pub pill_placement: String,
    /// The resend-last-dictation chord (#198). Empty = disabled.
    pub hotkey_resend: String,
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
    /// Dictation keeps its takes in (this app's) clipboard history:
    /// off by default (decision #183). When off, a dictation write is
    /// concealed from clipboard-history managers and suppressed from the
    /// capture poller; when on, the write is plain and recorded.
    pub dictation_keep_in_history: bool,
    /// The dictation server root, e.g. `http://192.168.1.20:11435`
    /// (decision #187: empty default — the app never calls anywhere
    /// unconfigured; a dictation trigger with this unset shows the
    /// first-run 'not configured' state instead of reaching the network).
    pub dictation_endpoint: String,
    /// The remembered capture device for dictation: an input-device name
    /// from the cpal picker. Empty means the system default input.
    pub dictation_device: String,
    /// The transcription model to request: a name from the server's
    /// `/models` list. Empty means the server's own default/loaded model —
    /// the same wire behavior as before this field existed, so an
    /// unconfigured install uploads the identical form.
    pub dictation_model: String,
    /// The cleanup (LLM) server root, e.g. `http://192.168.1.20:11434/v1`
    /// (an OpenAI-compatible base — Ollama serves `/v1`, as does
    /// api.openai.com). Empty default: the pass never runs and the
    /// dictation server's transcript stands as final.
    pub dictation_cleanup_endpoint: String,
    /// The cleanup model, from the cleanup server's `/models` list.
    /// Empty means the server's own default.
    pub dictation_cleanup_model: String,
    /// The cleanup system prompt. Empty = the built-in default polish
    /// prompt (see dictation::cleanup::DEFAULT_PROMPT).
    pub dictation_cleanup_prompt: String,
    /// The user's custom vocabulary, one name per line (commas and
    /// semicolons also separate). Injected into the cleanup system
    /// prompt so the LLM corrects only clear phonetic near-misses to the
    /// listed spellings. Empty = nothing injected.
    pub dictation_custom_names: String,
    /// The user's custom corrections, one mapping per line: `wrong ->
    /// right`. Injected into the cleanup system prompt so the LLM
    /// replaces the left side with the right side. Empty = nothing
    /// injected.
    pub dictation_custom_dictionary: String,
    /// Password/exclusion rules: skip capture on a content-regex match
    /// (optionally process-scoped), an excluded source process, or a
    /// do-not-monitor marker convention. Default: the major password
    /// managers (crate::exclusions::default_rules).
    pub exclusions: Vec<ExclusionRule>,
    /// Remembered settings-window size in logical pixels. Written live as
    /// the user resizes; restored when the window opens. A value below the
    /// minimum (an old version, a hand-edited file) is clamped at restore
    /// and rewritten valid — the file never keeps surfacing a bad size.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_window_size"
    )]
    pub window_size: Option<WindowSize>,
}

/// Lenient window-size read: a corrupted or oversized stored value (a
/// string, a negative or overflowing number like 1e309) loses only the
/// size, not the settings file — the rest of the user's fields stay
/// exactly as they wrote them. Valid integers read through unchanged.
fn lenient_window_size<'de, D>(d: D) -> Result<Option<WindowSize>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Option<serde_json::Value> = Option::deserialize(d)?;
    let Some(value) = raw else {
        return Ok(None);
    };
    let width = value.get("width").and_then(|w| w.as_u64());
    let height = value.get("height").and_then(|h| h.as_u64());
    Ok(width.zip(height).map(|(w, h)| WindowSize {
        width: w as usize,
        height: h as usize,
    }))
}

/// One resizable surface's stored size, in logical pixels (the unit that
/// survives mixed-DPI monitors).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowSize {
    pub width: usize,
    pub height: usize,
}

/// The window minimums, byte-for-byte the source of what tauri.conf.json
/// configures (a test in this module pins the config to these constants).
pub const MIN_WINDOW_WIDTH: usize = 420;
pub const MIN_WINDOW_HEIGHT: usize = 360;

impl WindowSize {
    /// Clamp into the window minimums: a stored value the OS would simply
    /// refuse re-opens at a valid size instead of ping-ponging.
    pub fn clamped(self) -> Self {
        Self {
            width: self.width.max(MIN_WINDOW_WIDTH),
            height: self.height.max(MIN_WINDOW_HEIGHT),
        }
    }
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
            // The dictate default stays clear of the clipboard
            // shift-chord family and of OpenWispr's Ctrl+Space hold
            // (#188 coexistence): Cmd+Shift+D on macOS, Ctrl+Alt+D
            // elsewhere.
            hotkey_dictate: if cfg!(target_os = "macos") {
                "Cmd+Shift+D".to_string()
            } else {
                "Ctrl+Alt+D".to_string()
            },
            // #198: the resend chord ships unbound — an empty description
            // is the disabled state, never an error.
            hotkey_resend: String::new(),
            dictation_trigger_mode: "hold".to_string(),
            pill_placement: crate::pill::PILL_PLACEMENT_DEFAULT.to_string(),
            start_minimized: true,
            move_pasted_to_top: true,
            dictation_keep_in_history: false,
            dictation_endpoint: String::new(),
            dictation_device: String::new(),
            dictation_model: String::new(),
            dictation_cleanup_endpoint: String::new(),
            dictation_cleanup_model: String::new(),
            dictation_cleanup_prompt: String::new(),
            dictation_custom_names: String::new(),
            dictation_custom_dictionary: String::new(),
            exclusions: crate::exclusions::default_rules(),
            window_size: None,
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

/// Where the dictation store (last-dictation slot, later the full panel
/// history) lives: same data dir posture as `stores.json`.
pub fn dictations_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("dictations.json"))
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
        if let Some(code) = hotkey_code(token) {
            return Some(Shortcut::new(Some(flags), code));
        }
        // fallback: the full KeyboardEvent.code vocabulary ("Backquote",
        // "F5", "Numpad2", "PageUp", …) via global-hotkey's own
        // case-insensitive parser — every key a real keyboard produces
        let mods = self
            .modifiers
            .iter()
            .map(|m| match m {
                HotkeyModifier::Ctrl => "Control",
                HotkeyModifier::Cmd => "Super",
                HotkeyModifier::Shift => "Shift",
                HotkeyModifier::Alt => "Alt",
            })
            .collect::<Vec<_>>()
            .join("+");
        let desc = if mods.is_empty() {
            token.to_string()
        } else {
            format!("{mods}+{token}")
        };
        std::str::FromStr::from_str(&desc).ok()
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
            if let Some(digit) = other.parse::<u8>().ok().filter(|d| *d < 10) {
                return Some(DIGIT_CODES[digit as usize]);
            }
            if let Some(code) = punctuation_code(other) {
                return Some(code);
            }
            // any single letter a-z, or "key"+letter ("keyd" → D)
            let letter = if other.len() == 1 && other.as_bytes()[0].is_ascii_alphabetic() {
                Some(other.to_uppercase())
            } else {
                other
                    .strip_prefix("key")
                    .map(|k| k.to_uppercase())
                    .filter(|k| k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic())
            };
            if let Some(l) = letter {
                return letter_code(&l);
            }
            None
        }
    }
}

/// Parse a hotkey description into the global-shortcut Shortcut form.
/// Returns None on garbage so callers fall back to the default.
pub fn parse_hotkey(desc: &str) -> Option<Shortcut> {
    Hotkey::parse(desc)?.to_shortcut()
}

/// The OS-facing shortcut for one role's description, with the resend
/// role's nullable shape (#198): an empty description is the disabled
/// state (None), never an error — for every other role emptiness stays
/// the parse failure it has always been. Garbage descriptions on any
/// role error so the strict all-or-nothing match surfaces them.
pub fn role_shortcut(role: Role, desc: &str) -> Result<Option<Shortcut>, String> {
    if matches!(role, Role::Resend) && desc.trim().is_empty() {
        return Ok(None);
    }
    parse_hotkey(desc)
        .map(Some)
        .ok_or_else(|| format!("unrecognized hotkey {desc:?}"))
}

/// One setting's new value. A change is exactly one field: the settings UI
/// commits a field when its value is complete (a hotkey on recording finish,
/// a toggle or limit on change, exclusions on saving a rule row), so apply
/// is all-or-nothing per change — validate, persist, publish, effect, or
/// nothing changes.
#[derive(Deserialize, PartialEq, Debug)]
#[serde(tag = "field", content = "value", rename_all = "snake_case")]
pub enum FieldPatch {
    Hotkey(String),
    HotkeyPrev(String),
    HotkeyNext(String),
    HotkeyDictate(String),
    HotkeyResend(String),
    DictationTriggerMode(String),
    PillPlacement(String),
    HistoryLimit(usize),
    CancelKey(String),
    StartMinimized(bool),
    MovePastedToTop(bool),
    Exclusions(Vec<ExclusionRule>),
    /// The dictation server root. An empty value is valid and means the
    /// first-run 'not configured' state — clearing the URL must never
    /// strand the app calling a remembered one.
    DictationEndpoint(String),
    /// The cleanup (LLM) server root. An empty value disables the
    /// cleanup pass entirely. Same format rules as
    /// DictationEndpoint: a plain URL only.
    DictationCleanupEndpoint(String),
    /// The cleanup model name; empty = the cleanup server's default.
    DictationCleanupModel(String),
    /// The cleanup system prompt; empty = the built-in default.
    DictationCleanupPrompt(String),
    /// The user's custom names, one per line (commas and semicolons
    /// also separate); empty = nothing injected into the cleanup
    /// prompt. Free text — the cleanup prompt composer is the only
    /// consumer, and unknown spacing is the user's intent.
    DictationCustomNames(String),
    /// The user's custom `wrong -> right` corrections, one per line;
    /// empty = nothing injected. Free text for the same reason: a line
    /// without a `->` separator contributes nothing (the composer
    /// skips it), and policing the format here would reject a draft
    /// mid-edit.
    DictationCustomDictionary(String),
    /// The remembered input-device name for dictation; empty = system
    /// default. Any name is storable (a device can vanish — a mid-run
    /// disconnect); the capture side resolves and errors honestly at
    /// trigger time.
    DictationDevice(String),
    /// The transcription model to request; empty = the server's default.
    /// Any value is storable (a model can vanish from the server's list —
    /// a mid-run swap); the transport sends it as the multipart `model`
    /// field and the server errors honestly at take time when unknown.
    DictationModel(String),
    /// Whether dictation takes enter this app's clipboard history.
    DictationKeepInHistory(bool),
    /// The settings window's remembered size. The window itself is the live
    /// consumer: the resize handler at the window applies settle values with
    /// a debounce, and the window's build restores from the cell. The
    /// window minimums are compiled here, so validation clamps instead of
    /// rejecting — a below-min size re-opens valid and the file rewrites.
    WindowSize(WindowSize),
}

/// An apply-time side effect the settings module cannot perform itself.
/// The production adapter (see [`TauriEffects`]) re-registers OS shortcuts
/// and pushes the history limit into the store side; tests record effects
/// through the same interface.
pub enum Effect {
    /// The hotkey set to register and the one it replaces: on failure the
    /// previous set restores, so the OS never ends up worse than before.
    /// (Boxed: the set is not copied around by value — the variant-size
    /// lint fires once the fifth description rides along.)
    ReRegisterHotkeys {
        to: Box<HotkeySet>,
        from: Box<HotkeySet>,
    },
    HistoryLimit(usize),
}

/// The hotkey descriptions of a settings snapshot, owned so an effect
/// outlives the in-progress patch.
#[derive(Clone)]
pub struct HotkeySet {
    pub hotkey: String,
    pub hotkey_prev: String,
    pub hotkey_next: String,
    pub hotkey_dictate: String,
    pub hotkey_resend: String,
}

impl HotkeySet {
    /// The description owning a role, the same mapping as
    /// Settings::hotkey_desc for the snapshot form the effects carry.
    pub fn role_desc(&self, role: Role) -> &str {
        match role {
            Role::Main => &self.hotkey,
            Role::Prev => &self.hotkey_prev,
            Role::Next => &self.hotkey_next,
            Role::Dictate => &self.hotkey_dictate,
            Role::Resend => &self.hotkey_resend,
        }
    }
}

impl Settings {
    pub fn hotkey_set(&self) -> HotkeySet {
        HotkeySet {
            hotkey: self.hotkey.clone(),
            hotkey_prev: self.hotkey_prev.clone(),
            hotkey_next: self.hotkey_next.clone(),
            hotkey_dictate: self.hotkey_dictate.clone(),
            hotkey_resend: self.hotkey_resend.clone(),
        }
    }
}

/// apply()'s environment-dependent side effects, injected behind one method.
pub trait ApplyEffects {
    fn effect(&mut self, effect: &Effect) -> Result<(), String>;
}

/// The live settings value: every consumer reads the current settings here,
/// and apply() publishes into it. A consumer reading per event always sees
/// the latest applied value — a change never waits for a restart. One apply
/// at a time is serialized through the cell's gate, so concurrent applies
/// never drop each other's fields.
pub struct SettingsCell {
    settings: std::sync::RwLock<Settings>,
    gate: std::sync::Mutex<()>,
}

impl SettingsCell {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings: std::sync::RwLock::new(settings),
            gate: std::sync::Mutex::new(()),
        }
    }

    pub fn snapshot(&self) -> Settings {
        self.settings
            .read()
            .expect("settings cell poisoned")
            .clone()
    }

    pub fn with<R>(&self, read: impl FnOnce(&Settings) -> R) -> R {
        read(&self.settings.read().expect("settings cell poisoned"))
    }

    fn publish(&self, settings: Settings) {
        *self.settings.write().expect("settings cell poisoned") = settings;
    }
}

/// The exclusions rules compiled from the live settings. apply() keeps it
/// the compiled image of the live settings' exclusion list, so a consumer
/// reads current rules and nothing re-derives them per poll.
pub struct RulesCell(std::sync::RwLock<ExclusionRules>);

impl RulesCell {
    pub fn new(rules: ExclusionRules) -> Self {
        Self(std::sync::RwLock::new(rules))
    }

    #[cfg(test)]
    pub fn with<R>(&self, read: impl FnOnce(&ExclusionRules) -> R) -> R {
        read(&self.0.read().expect("rules cell poisoned"))
    }

    /// Borrows the compiled rules for the duration of a poll cycle, so the
    /// watcher reads live values without cloning them.
    pub fn borrow(&self) -> std::sync::RwLockReadGuard<'_, ExclusionRules> {
        self.0.read().expect("rules cell poisoned")
    }

    pub fn with_write<R>(&self, write: impl FnOnce(&mut ExclusionRules) -> R) -> R {
        write(&mut self.0.write().expect("rules cell poisoned"))
    }
}

/// Validate and fold a patch into `updated`.
/// What apply() must run after a validated patch folds in.
enum EffectKind {
    Hotkeys,
    HistoryLimit(usize),
}

fn commit(updated: &mut Settings, patch: FieldPatch) -> Result<Option<EffectKind>, String> {
    let mut hotkey_change = false;
    let mut limit = None;
    match patch {
        FieldPatch::Hotkey(next) => {
            parse_hotkey(&next).ok_or_else(|| format!("unrecognized hotkey {:?}", next))?;
            updated.hotkey = next;
            hotkey_change = true;
        }
        FieldPatch::HotkeyPrev(next) => {
            parse_hotkey(&next).ok_or_else(|| format!("unrecognized hotkey {:?}", next))?;
            updated.hotkey_prev = next;
            hotkey_change = true;
        }
        FieldPatch::HotkeyNext(next) => {
            parse_hotkey(&next).ok_or_else(|| format!("unrecognized hotkey {:?}", next))?;
            updated.hotkey_next = next;
            hotkey_change = true;
        }
        FieldPatch::HotkeyDictate(next) => {
            parse_hotkey(&next).ok_or_else(|| format!("unrecognized hotkey {:?}", next))?;
            updated.hotkey_dictate = next;
            hotkey_change = true;
        }
        FieldPatch::HotkeyResend(next) => {
            // The resend role's nullable shape (#198): empty (after the
            // trim the field normalizes with) is the disabled state,
            // never an error; a non-empty description must still parse.
            // Either way the OS set re-registers.
            let next = next.trim().to_string();
            role_shortcut(Role::Resend, &next)?;
            updated.hotkey_resend = next;
            hotkey_change = true;
        }
        FieldPatch::DictationTriggerMode(mode) => {
            const MODES: [&str; 2] = ["hold", "toggle"];
            let mode = mode.trim().to_lowercase();
            if !MODES.contains(&mode.as_str()) {
                return Err(format!(
                    "unrecognized dictation trigger mode {:?} (expected hold or toggle)",
                    mode
                ));
            }
            updated.dictation_trigger_mode = mode;
        }
        FieldPatch::PillPlacement(placement) => {
            const PLACEMENTS: [&str; 5] = [
                "center",
                "bottom-center",
                "bottom-left",
                "bottom-right",
                "top-center",
            ];
            let placement = placement.trim().to_lowercase();
            if !PLACEMENTS.contains(&placement.as_str()) {
                return Err(format!(
                    "unrecognized pill placement {:?} (expected bottom-center, bottom-left, bottom-right, top-center, or center)",
                    placement
                ));
            }
            updated.pill_placement = placement;
        }
        FieldPatch::HistoryLimit(new_limit) => {
            updated.history_limit = new_limit.max(1);
            limit = Some(updated.history_limit);
        }
        FieldPatch::CancelKey(cancel_key) => {
            const CANCEL_KEYS: [&str; 2] = ["escape", "space"];
            let key = cancel_key.to_lowercase();
            if !CANCEL_KEYS.contains(&key.as_str()) {
                return Err(format!(
                    "unrecognized cancel key {:?} (expected escape or space)",
                    cancel_key
                ));
            }
            updated.cancel_key = key;
        }
        FieldPatch::StartMinimized(value) => {
            updated.start_minimized = value;
        }
        FieldPatch::MovePastedToTop(value) => {
            updated.move_pasted_to_top = value;
        }
        FieldPatch::DictationEndpoint(url) => {
            let trimmed = url.trim().to_string();
            if !trimmed.is_empty() {
                // The one format authority: what the transport's URL join
                // accepts, validated at the settings seam instead of the
                // first take. A non-http(s) scheme points the app
                // somewhere no dictation server speaks.
                let parsed = reqwest::Url::parse(&trimmed)
                    .map_err(|e| format!("invalid dictation endpoint {trimmed:?}: {e}"))?;
                if parsed.scheme() != "http" && parsed.scheme() != "https" {
                    return Err(format!(
                        "invalid dictation endpoint {trimmed:?} (expected an http(s):// URL)"
                    ));
                }
            }
            updated.dictation_endpoint = trimmed;
        }
        FieldPatch::DictationDevice(device) => {
            updated.dictation_device = device.trim().to_string();
        }
        FieldPatch::DictationModel(model) => {
            updated.dictation_model = model.trim().to_string();
        }
        FieldPatch::DictationCleanupEndpoint(url) => {
            let trimmed = url.trim().to_string();
            if !trimmed.is_empty() {
                // Same format authority as the dictation endpoint: an
                // http(s) URL validated at the settings seam, never at
                // the first take.
                let parsed = reqwest::Url::parse(&trimmed)
                    .map_err(|e| format!("invalid cleanup endpoint {trimmed:?}: {e}"))?;
                if parsed.scheme() != "http" && parsed.scheme() != "https" {
                    return Err(format!(
                        "invalid cleanup endpoint {trimmed:?} (expected an http(s):// URL)"
                    ));
                }
            }
            updated.dictation_cleanup_endpoint = trimmed;
        }
        FieldPatch::DictationCleanupModel(model) => {
            updated.dictation_cleanup_model = model.trim().to_string();
        }
        FieldPatch::DictationCleanupPrompt(prompt) => {
            updated.dictation_cleanup_prompt = prompt;
        }
        FieldPatch::DictationCustomNames(names) => {
            updated.dictation_custom_names = names;
        }
        FieldPatch::DictationCustomDictionary(dictionary) => {
            updated.dictation_custom_dictionary = dictionary;
        }
        FieldPatch::DictationKeepInHistory(value) => {
            updated.dictation_keep_in_history = value;
        }
        FieldPatch::Exclusions(exclusions) => {
            // Validate every content regex before saving so a typo in one
            // entry cannot quietly disable the rules (compilation degrades
            // to a literal match, but the editor tells the user up front).
            for rule in &exclusions {
                if !rule.pattern.is_empty() {
                    regex::Regex::new(&rule.pattern).map_err(|e| {
                        format!("invalid exclusion pattern {:?}: {}", rule.pattern, e)
                    })?;
                }
            }
            updated.exclusions = exclusions;
        }
        FieldPatch::WindowSize(size) => {
            updated.window_size = Some(size.clamped());
        }
    }
    Ok(match (hotkey_change, limit) {
        (true, _) => Some(EffectKind::Hotkeys),
        (false, Some(limit)) => Some(EffectKind::HistoryLimit(limit)),
        (false, None) => None,
    })
}

/// Save the settings file, creating its parent directory. Persisting is
/// all-or-nothing: reported errors are the caller's signal that the patch
/// must not go live.
fn persist(settings: &Settings, path: &PathBuf) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("creating {}: {}", path.display(), e))?;
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("serializing settings: {}", e))?;
    std::fs::write(path, json).map_err(|e| format!("writing {}: {}", path.display(), e))
}

/// Apply one field: validate it, persist the new settings, publish the live
/// value (and its compiled rules), then run the effect. Any earlier step
/// failing leaves the live value untouched — a patch either fully applies
/// or nothing changes. Persisting is the gate: a failed write reports an
/// error and the visible value snaps back because nothing was published.
pub fn apply(
    cell: &SettingsCell,
    rules_cell: &RulesCell,
    path: Option<&PathBuf>,
    patch: FieldPatch,
    effects: &mut dyn ApplyEffects,
) -> Result<Settings, String> {
    // Serializes the whole snapshot→publish window: two concurrent applies
    // otherwise both fold onto the same base and the later persist/publish
    // silently drops the earlier field until restart.
    let _gate = cell.gate.lock().expect("settings gate poisoned");
    let mut updated = cell.snapshot();
    let from = updated.hotkey_set();
    let effect = commit(&mut updated, patch)?;
    let from = if matches!(effect, Some(EffectKind::Hotkeys)) {
        Some(from)
    } else {
        None
    };

    // The effect runs before anything else changes: hotkeys prove the OS
    // accepted the patch before disk or the live value commit it. A failed
    // effect leaves the cell, the file and the compiled rules untouched;
    // a failed hotkey registration restores the previous set first.
    let effect = effect.map(|kind| match kind {
        EffectKind::Hotkeys => Effect::ReRegisterHotkeys {
            to: Box::new(updated.hotkey_set()),
            from: Box::new(from.expect("hotkey effect carries its rollback set")),
        },
        EffectKind::HistoryLimit(limit) => Effect::HistoryLimit(limit),
    });
    if let Some(effect) = &effect {
        effects.effect(effect)?;
    }

    if let Some(path) = path {
        persist(&updated, path)?;
    }
    cell.publish(updated.clone());
    // Cheap: exclusions are a handful of regexes; always recompiling keeps
    // the compiled rules an invariant image of the live settings instead
    // of a stateful refresh that can drift.
    rules_cell.with_write(|rules| *rules = ExclusionRules::compile(&updated.exclusions));
    Ok(updated)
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

    pub fn save(&self, path: &PathBuf) -> Result<(), String> {
        persist(self, path)
    }
}

#[tauri::command]
pub fn get_settings(settings: tauri::State<SettingsCell>) -> Settings {
    settings.snapshot()
}

/// The running app's version (display only): the settings page renders it
/// beside the update controls and, via lib.rs, the tray menu.
#[tauri::command]
pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Update one field and persist: validate, persist, publish the live value,
/// then run the owned effect (hotkeys re-register; limits push). A failure
/// anywhere before the effect leaves the live value untouched.
#[tauri::command]
pub fn update_settings(
    app: tauri::AppHandle,
    settings: tauri::State<SettingsCell>,
    rules: tauri::State<RulesCell>,
    patch: FieldPatch,
) -> Result<Settings, String> {
    let path = settings_path(&app);
    let mut effects = TauriEffects { app: &app };
    apply(&settings, &rules, path.as_ref(), patch, &mut effects)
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
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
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
        line.starts_with("Exec=")
            .then(|| line["Exec=".len()..].to_string())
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
    xdg_desktop_exec_name(content).is_some_and(|entry_name| entry_name == exe_name.to_lowercase())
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
/// The production effect adapter: OS shortcut re-registration and the
/// history-limit push into the store side.
struct TauriEffects<'a> {
    app: &'a tauri::AppHandle,
}

/// Effect-free adapter: for patches whose committed field carries no OS or
/// store side effect (window geometry), including the startup self-heal
/// reapply that runs before any effect-capable machinery is wired.
pub struct NoEffects;

impl ApplyEffects for NoEffects {
    fn effect(&mut self, _effect: &Effect) -> Result<(), String> {
        Ok(())
    }
}

impl ApplyEffects for TauriEffects<'_> {
    fn effect(&mut self, effect: &Effect) -> Result<(), String> {
        match effect {
            Effect::ReRegisterHotkeys { to, from } => {
                match crate::hotkey_registry::match_hotkeys(self.app, to) {
                    Ok(()) => Ok(()),
                    Err(err) => {
                        // leave the OS no worse than before the patch
                        match crate::hotkey_registry::match_hotkeys(self.app, from) {
                            Ok(()) => Err(err),
                            Err(restore_err) => {
                                Err(format!("{err}/restore failed too: {restore_err}"))
                            }
                        }
                    }
                }
            }
            Effect::HistoryLimit(limit) => {
                let state: tauri::State<crate::state::AppState> = self.app.state();
                state.set_limits(*limit);
                Ok(())
            }
        }
    }
}

/// Suspend all global hotkey registration (used while the settings UI
/// records a key press, so recording doesn't trigger the actions).
#[tauri::command]
pub fn suspend_global_hotkeys(app: tauri::AppHandle) -> Result<(), String> {
    crate::hotkey_registry::suspend(&app)
}

/// Re-register the global hotkeys from the live settings.
#[tauri::command]
pub fn resume_global_hotkeys(app: tauri::AppHandle) -> Result<(), String> {
    crate::hotkey_registry::resume(&app)
}

/// Digit "0".."9" to keyboard code. Top-row digits sit under the app's
/// slot-jump digits (Ctrl+Shift+1..9 reserved) but remain bindable in
/// principle; the table exists so a plain digit token parses instead of
/// failing as garbage.
const DIGIT_CODES: [Code; 10] = [
    Code::Digit0,
    Code::Digit1,
    Code::Digit2,
    Code::Digit3,
    Code::Digit4,
    Code::Digit5,
    Code::Digit6,
    Code::Digit7,
    Code::Digit8,
    Code::Digit9,
];

/// Punctuation token (KeyboardEvent.key symbol, or its spelled name) to
/// keyboard code. Accepts both forms so hand-edited settings and recorder
/// output both parse.
fn punctuation_code(token: &str) -> Option<Code> {
    let code = match token {
        "`" | "backquote" => Code::Backquote,
        "-" | "minus" => Code::Minus,
        "=" | "equal" => Code::Equal,
        "[" | "bracketleft" => Code::BracketLeft,
        "]" | "bracketright" => Code::BracketRight,
        "\\" | "backslash" => Code::Backslash,
        ";" | "semicolon" => Code::Semicolon,
        "'" | "quote" => Code::Quote,
        "," | "comma" => Code::Comma,
        "." | "period" => Code::Period,
        "/" | "slash" => Code::Slash,
        _ => return None,
    };
    Some(code)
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
    fn backquote_and_digits_parse() {
        let shortcut = parse_hotkey("Ctrl+`").unwrap();
        assert!(
            format!("{shortcut:?}")
                .to_ascii_lowercase()
                .contains("backquote")
        );
        for digit in "0123456789".chars() {
            assert!(
                parse_hotkey(&format!("Ctrl+{digit}")).is_some(),
                "digit {digit} rejected"
            );
        }
        // both symbol and spelled-name forms parse to one code
        assert_eq!(parse_hotkey("Ctrl+`"), parse_hotkey("Ctrl+backquote"));
    }

    #[test]
    fn full_code_vocabulary_parses() {
        // any real key parses, not just the allowlist: F-keys, numpad,
        // PageUp/PageDown, media-less layout keys
        for token in ["KeyV", "Backquote", "F5", "Numpad2", "PageUp", "Minus"] {
            assert!(
                parse_hotkey(&format!("Ctrl+{token}")).is_some(),
                "{token} rejected"
            );
        }
    }

    #[test]
    fn legacy_vocabulary_still_parses() {
        // saved settings strings keep working
        for token in [
            "v", "keyd", "Left", "Space", "Enter", "Home", "End", "PageDown",
        ] {
            assert!(
                parse_hotkey(&format!("Ctrl+{token}")).is_some(),
                "{token} rejected"
            );
        }
    }

    #[test]
    fn every_punctuation_token_parses() {
        for token in ["-", "=", "[", "]", "\\", ";", "'", ",", ".", "/"] {
            assert!(
                parse_hotkey(&format!("Ctrl+{token}")).is_some(),
                "punctuation {token} rejected"
            );
        }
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
        settings.save(&path).unwrap();
        let patched = Settings {
            cancel_key: "space".into(),
            ..Settings::default()
        };
        patched.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert!(loaded.cancel_is_space());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dictate_field_patches_follow_the_commit_protocol() {
        let mut effects = RecordingEffects::default();
        let cell = SettingsCell::new(Settings::default());
        let dir = std::env::temp_dir()
            .join("ripcut-settings-test-apply")
            .join("dictate");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        // The dictate hotkey patch validates like any hotkey: a valid
        // chord commits and re-registers; a garbage one rejects
        // all-or-nothing. The mode validates against its two values and
        // never re-registers.
        for (patch, ok) in [
            (FieldPatch::HotkeyDictate("Ctrl+Shift+K".into()), true),
            (FieldPatch::HotkeyDictate("Nope+Phone".into()), false),
            (FieldPatch::DictationTriggerMode("toggle".into()), true),
            (FieldPatch::DictationTriggerMode("hold".into()), true),
            (FieldPatch::DictationTriggerMode("banana".into()), false),
            (FieldPatch::PillPlacement("bottom-center".into()), true),
            (FieldPatch::PillPlacement("bottom-left".into()), true),
            (FieldPatch::PillPlacement("top-center".into()), true),
            (FieldPatch::PillPlacement("bottom-right".into()), true),
            (FieldPatch::PillPlacement("banana".into()), false),
        ] {
            let result = apply(
                &cell,
                &RulesCell::new(ExclusionRules::none()),
                Some(&path),
                patch,
                &mut effects,
            );
            if result.is_ok() != ok {
                panic!("patch ok mismatch: {result:?} (expected ok={ok})");
            }
        }
        // The committed state: the valid dictate chord and the last
        // applied mode are live; nothing else moved.
        let snap = cell.snapshot();
        assert_eq!(snap.hotkey_dictate, "Ctrl+Shift+K");
        assert_eq!(snap.dictation_trigger_mode, "hold");
        assert!(snap.dictation_mode() == DictateMode::Hold);
        // exactly one re-register effect — the valid dictate chord
        assert_eq!(effects.hotkeys.len(), 1);
        assert_eq!(effects.hotkeys[0].hotkey_dictate, "Ctrl+Shift+K");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dictation_field_patches_follow_the_commit_protocol() {
        let mut effects = RecordingEffects::default();
        let cell = SettingsCell::new(Settings::default());
        let dir = std::env::temp_dir()
            .join("ripcut-settings-test-apply")
            .join("dictation-settings");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        for (patch, ok) in [
            (
                FieldPatch::DictationEndpoint("http://127.0.0.1:11435".into()),
                true,
            ),
            (FieldPatch::DictationEndpoint("  ".into()), true),
            (FieldPatch::DictationEndpoint("not a url".into()), false),
            (
                FieldPatch::DictationEndpoint("ftp://host:11435".into()),
                false,
            ),
            (FieldPatch::DictationDevice("Blue Yeti".into()), true),
            (FieldPatch::DictationKeepInHistory(true), true),
        ] {
            let result = apply(
                &cell,
                &RulesCell::new(ExclusionRules::none()),
                Some(&path),
                patch,
                &mut effects,
            );
            if result.is_ok() != ok {
                panic!("patch ok mismatch: {result:?} (expected ok={ok})");
            }
        }
        // The last accepted endpoint patch ("  ") trims to the first-run
        // empty state; the device and toggle live alongside it, and the
        // hotkey registry is untouched by dictation-only fields.
        let snap = cell.snapshot();
        assert_eq!(snap.dictation_endpoint, "");
        assert_eq!(snap.dictation_device, "Blue Yeti");
        assert!(snap.dictation_keep_in_history);
        assert!(effects.hotkeys.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The resend field's commit protocol (#198): empty applies as the
    /// disabled state (no error, and the OS set re-registers without the
    /// chord), garbage rejects all-or-nothing like any hotkey, a valid
    /// chord commits and re-registers.
    #[test]
    fn resend_field_patches_follow_the_commit_protocol() {
        let mut effects = RecordingEffects::default();
        let cell = SettingsCell::new(Settings::default());
        let dir = std::env::temp_dir()
            .join("ripcut-settings-test-apply")
            .join("resend");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        // (description as committed, whether apply() accepts it, patch maker)
        type ResendPatch = (&'static str, bool, fn() -> FieldPatch);
        let patches: [ResendPatch; 4] = [
            ("Ctrl+Alt+R", true, || {
                FieldPatch::HotkeyResend("Ctrl+Alt+R".into())
            }),
            ("", true, || FieldPatch::HotkeyResend(String::new())),
            ("  ", true, || FieldPatch::HotkeyResend("  ".into())),
            ("Nope+Phone", false, || {
                FieldPatch::HotkeyResend("Nope+Phone".into())
            }),
        ];
        for (desc, ok, make) in patches {
            let result = apply(
                &cell,
                &RulesCell::new(ExclusionRules::none()),
                Some(&path),
                make(),
                &mut effects,
            );
            let applied = result.is_ok();
            assert_eq!(applied, ok, "resend {desc:?} → {result:?}");
            // a rejected patch publishes nothing; an applied one is live
            if applied {
                assert_eq!(
                    cell.snapshot().hotkey_resend,
                    desc.trim(),
                    "{desc:?} must be the live value"
                );
            }
        }
        assert_eq!(effects.hotkeys.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleared_dictation_endpoint_lands_empty_and_persists_so() {
        // clearing the URL (first-run state restores) is a valid commit
        let mut effects = RecordingEffects::default();
        let (cell, _rules, path) = test_apply(
            "dictation-endpoint-clear",
            FieldPatch::DictationEndpoint("   ".into()),
            &mut effects,
        );
        assert_eq!(cell.with(|s| s.dictation_endpoint.clone()), "");
        assert_eq!(Settings::load(&path).dictation_endpoint, "");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_resend_field_defaults_empty_and_persistent_files_keep_it() {
        // Ship state: unbound (disabled), and a settings file written by
        // an older build (no hotkey_resend key) loads "" identically —
        // serde default fills it in.
        let dir = std::env::temp_dir().join("ripcut-settings-test-legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let legacy = serde_json::json!({
            "hotkey": "Cmd+Shift+V",
            "hotkey_prev": "Ctrl+Shift+Left",
            "hotkey_next": "Ctrl+Shift+Right",
            "hotkey_dictate": "Cmd+Shift+D",
            "dictation_trigger_mode": "hold",
            "pill_placement": "bottom-center",
            "history_limit": 100,
            "cancel_key": "escape",
            "start_minimized": true,
            "move_pasted_to_top": true,
            "dictation_keep_in_history": false,
            "exclusions": []
        });
        std::fs::write(&path, legacy.to_string()).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(Settings::default().hotkey_resend, "");
        assert_eq!(loaded.hotkey_resend, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn role_shortcut_treats_only_the_resend_emptiness_as_disabled() {
        // The nullable shape is the resend role's, not a general empty
        // tolerance: other roles keep their loud parse failure on "".
        assert_eq!(
            role_shortcut(Role::Resend, ""),
            Ok(None),
            "empty resend is the disabled state"
        );
        assert_eq!(
            role_shortcut(Role::Resend, "   "),
            Ok(None),
            "blank resend is the disabled state"
        );
        assert!(role_shortcut(Role::Resend, "Ctrl+Alt+R").is_ok());
        assert!(role_shortcut(Role::Main, "").is_err());
        assert!(role_shortcut(Role::Dictate, "").is_err());
        assert!(role_shortcut(Role::Resend, "Banana+Phone").is_err());
    }

    /// Records the effects apply() runs, standing in for the OS adapter.
    #[derive(Default)]
    struct RecordingEffects {
        hotkeys: Vec<HotkeySet>,
        limits: Vec<usize>,
        fail: bool,
    }

    impl ApplyEffects for RecordingEffects {
        fn effect(&mut self, effect: &Effect) -> Result<(), String> {
            if self.fail {
                return Err("effect failed".into());
            }
            match effect {
                Effect::ReRegisterHotkeys { to, .. } => self.hotkeys.push(to.as_ref().clone()),
                Effect::HistoryLimit(limit) => self.limits.push(*limit),
            }
            Ok(())
        }
    }

    fn test_apply(
        dir_name: &str,
        patch: FieldPatch,
        effects: &mut RecordingEffects,
    ) -> (SettingsCell, RulesCell, PathBuf) {
        let dir = std::env::temp_dir()
            .join("ripcut-settings-test-apply")
            .join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let cell = SettingsCell::new(Settings::default());
        let rules = RulesCell::new(ExclusionRules::none());
        apply(&cell, &rules, Some(&path), patch, effects).expect("apply");
        (cell, rules, path)
    }

    #[test]
    fn apply_publishes_live_and_persists() {
        let mut effects = RecordingEffects::default();
        let (cell, _rules, path) = test_apply(
            "cancel",
            FieldPatch::CancelKey("space".into()),
            &mut effects,
        );
        assert!(cell.with(|s| s.cancel_is_space()));
        let loaded = Settings::load(&path);
        assert!(loaded.cancel_is_space());
        assert!(effects.hotkeys.is_empty() && effects.limits.is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn apply_runs_owned_effects() {
        let mut effects = RecordingEffects::default();
        let (cell, _rules, _path) = test_apply(
            "hotkey",
            FieldPatch::Hotkey("Ctrl+Shift+G".into()),
            &mut effects,
        );
        assert_eq!(cell.with(|s| s.hotkey.clone()), "Ctrl+Shift+G");
        assert_eq!(effects.hotkeys.len(), 1);
        assert_eq!(effects.hotkeys[0].hotkey, "Ctrl+Shift+G");
        let mut effects = RecordingEffects::default();
        let (cell, _rules, _path) = test_apply("limit", FieldPatch::HistoryLimit(7), &mut effects);
        assert_eq!(cell.snapshot().history_limit, 7);
        assert_eq!(effects.limits, vec![7]);
        assert!(effects.hotkeys.is_empty());
    }

    #[test]
    fn failed_persist_never_publishes() {
        let mut effects = RecordingEffects::default();
        let dir = std::env::temp_dir().join("ripcut-settings-test-apply-fail");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // a directory where the file belongs makes every write fail
        let blocker = dir.join("settings.json");
        std::fs::create_dir(&blocker).unwrap();
        let cell = SettingsCell::new(Settings::default());
        let rules = RulesCell::new(ExclusionRules::none());
        let err = apply(
            &cell,
            &rules,
            Some(&path),
            FieldPatch::CancelKey("space".into()),
            &mut effects,
        )
        .expect_err("persist failure propagates");
        assert!(err.contains("settings.json"));
        assert!(!cell.with(|s| s.cancel_is_space()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_effect_never_commits_disk_or_live() {
        let mut effects = RecordingEffects {
            fail: true,
            ..RecordingEffects::default()
        };
        let cell = SettingsCell::new(Settings::default());
        let rules = RulesCell::new(ExclusionRules::none());
        let dir = std::env::temp_dir().join("ripcut-settings-test-effect-fail");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        cell.snapshot().save(&path).unwrap();

        let err = apply(
            &cell,
            &rules,
            Some(&path),
            FieldPatch::Hotkey("Ctrl+Shift+G".into()),
            &mut effects,
        )
        .expect_err("effect failure propagates");
        assert_eq!(err, "effect failed");
        assert_eq!(cell.snapshot().hotkey, Settings::default().hotkey);
        assert_eq!(Settings::load(&path).hotkey, Settings::default().hotkey);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_patch_rejects_before_publishing() {
        let mut effects = RecordingEffects::default();
        let dir = std::env::temp_dir().join("ripcut-settings-test-apply-invalid");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let cell = SettingsCell::new(Settings::default());
        let rules = RulesCell::new(ExclusionRules::none());
        assert!(
            apply(
                &cell,
                &rules,
                Some(&path),
                FieldPatch::Hotkey("Banana+Phone".into()),
                &mut effects
            )
            .is_err()
        );
        assert!(cell.snapshot().hotkey != "Banana+Phone");
        assert!(effects.hotkeys.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_recompiles_rules_from_live_settings() {
        let mut effects = RecordingEffects::default();
        let (cell, rules, path) = test_apply(
            "rules",
            FieldPatch::Exclusions(vec![ExclusionRule::scoped("secret-[0-9]+", None)]),
            &mut effects,
        );
        let _ = cell;
        assert!(rules.with(|r| r.matches("pass: secret-1234", None)));
        assert!(!rules.with(|r| r.matches("hello world", None)));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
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
            hotkey_dictate: "Ctrl+Shift+K".into(),
            hotkey_resend: "Ctrl+Alt+R".into(),
            dictation_trigger_mode: "toggle".into(),
            pill_placement: "bottom-right".into(),
            history_limit: 42,
            cancel_key: "space".into(),
            start_minimized: true,
            move_pasted_to_top: true,
            dictation_keep_in_history: true,
            dictation_endpoint: "http://192.168.1.20:11435".into(),
            dictation_device: "Blue Yeti".into(),
            dictation_model: "parakeet".into(),
            dictation_cleanup_endpoint: "http://192.168.1.20:11434/v1".into(),
            dictation_cleanup_model: "llama3.2:3b".into(),
            dictation_cleanup_prompt: "keep it verbatim".into(),
            dictation_custom_names: "Kristin\nAlex".into(),
            dictation_custom_dictionary: "olama -> Ollama".into(),
            exclusions: vec![ExclusionRule::scoped("secret-[0-9]+", Some("Vault"))],
            window_size: Some(WindowSize {
                width: 700,
                height: 600,
            }),
        };
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.history_limit, 42);
        assert_eq!(loaded.hotkey, "Ctrl+Alt+B");
        assert_eq!(loaded.cancel_key, "space");
        assert!(loaded.cancel_is_space());
        assert_eq!(loaded.exclusions.len(), 1);
        assert_eq!(loaded.exclusions[0].pattern, "secret-[0-9]+");
        assert_eq!(loaded.exclusions[0].process.as_deref(), Some("Vault"));
        assert!(loaded.dictation_keep_in_history);
        assert_eq!(
            loaded.dictation_endpoint.as_str(),
            "http://192.168.1.20:11435"
        );
        assert_eq!(loaded.dictation_device.as_str(), "Blue Yeti");
        assert_eq!(loaded.dictation_model.as_str(), "parakeet");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_settings_with_skip_empty_still_load() {
        let legacy = r#"{"hotkey":"Ctrl+Shift+V","hotkey_prev":"Ctrl+Shift+Left","hotkey_next":"Ctrl+Shift+Right","history_limit":10,"skip_empty":true,"start_minimized":false,"move_pasted_to_top":false}"#;
        let loaded: Settings = serde_json::from_str(legacy).unwrap();
        assert_eq!(loaded.hotkey, "Ctrl+Shift+V");
        assert!(!loaded.start_minimized);
        assert!(!loaded.move_pasted_to_top);
        // the dictation flag defaults off on a file that predates it
        assert!(!loaded.dictation_keep_in_history);
    }

    #[test]
    fn a_poisoned_window_size_loses_only_itself() {
        // a corrupted value (oversized float, negative, wrong type) must
        // not take the user's whole settings file down with it: the size
        // drops out and every other field survives load
        let text = r#"{
            "hotkey": "Ctrl+Alt+B",
            "hotkey_prev": "Ctrl+Shift+Left",
            "hotkey_next": "Ctrl+Shift+Right",
            "history_limit": 42,
            "cancel_key": "escape",
            "start_minimized": true,
            "move_pasted_to_top": true,
            "exclusions": [],
            "window_size": { "width": "bogus", "height": 1e308 }
        }"#;
        let settings: Settings = serde_json::from_str(text).expect("poison drops the size");
        assert_eq!(settings.window_size, None);
        assert_eq!(settings.hotkey, "Ctrl+Alt+B");
        assert_eq!(settings.history_limit, 42);
        assert_eq!(settings.cancel_key, "escape");
    }

    #[test]
    fn window_size_applies_clamped_and_persists() {
        let mut effects = RecordingEffects::default();
        let (cell, _rules, path) = test_apply(
            "window-size-clamp",
            FieldPatch::WindowSize(WindowSize {
                width: 100,
                height: 50,
            }),
            &mut effects,
        );
        // below-min input self-heals to the minimums: the live value and
        // the file both carry the valid size
        assert_eq!(
            cell.with(|s| s.window_size),
            Some(WindowSize {
                width: MIN_WINDOW_WIDTH,
                height: MIN_WINDOW_HEIGHT,
            })
        );
        assert_eq!(
            Settings::load(&path).window_size,
            Some(WindowSize {
                width: MIN_WINDOW_WIDTH,
                height: MIN_WINDOW_HEIGHT,
            })
        );
    }

    #[test]
    fn window_size_wire_tag_is_snake_case_object() {
        let json = serde_json::json!({
            "field": "window_size",
            "value": { "width": 700, "height": 600 }
        });
        let patch: FieldPatch = serde_json::from_value(json).expect("wire patch parses");
        assert_eq!(
            patch,
            FieldPatch::WindowSize(WindowSize {
                width: 700,
                height: 600
            })
        );
    }

    /// The minimums live here as the compiled source; tauri.conf.json's
    /// minWidth/minHeight must stay byte-equal to them, so the window the
    /// OS enforces never disagrees with the values the seam validates.
    #[test]
    fn window_minimums_match_tauri_config() {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let text = std::fs::read_to_string(format!("{manifest}/tauri.conf.json"))
            .expect("tauri.conf.json readable");
        let config: serde_json::Value = serde_json::from_str(&text).expect("config parses");
        let window = config["app"]["windows"]
            .as_array()
            .expect("windows list")
            .iter()
            .find(|w| w["label"] == "settings")
            .expect("settings window configured");
        assert_eq!(
            window["minWidth"],
            serde_json::json!(MIN_WINDOW_WIDTH as u32)
        );
        assert_eq!(
            window["minHeight"],
            serde_json::json!(MIN_WINDOW_HEIGHT as u32)
        );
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
        assert!(!xdg_desktop_runs_app(
            "Exec=/usr/bin/ripcut-snap\n",
            "ripcut"
        ));
        assert!(!xdg_desktop_runs_app("Exec=/usr/bin/ripcut\n", "other"));
    }
}
