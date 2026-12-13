//! The executor: the one place each keyrouter::Action gets meaning.
//!
//! Route-emitted actions, webview bezel commands, and the tray all
//! interpret keys through the functions here. Deliberately thin: state
//! decisions live in the router core (keyrouter::Core); this module
//! performs what the router decided — the paste seam, the paste-bridge
//! trigger — once, behind one name.

use tauri::{AppHandle, Emitter, Manager};

#[cfg(target_os = "windows")]
use crate::keyhook::{self, KeyEvent};
#[cfg(not(target_os = "windows"))]
use crate::keyhook_placeholder::{self as keyhook, KeyEvent};
use crate::keyrouter;
use crate::state::AppState;

const VIEW_EVENT: &str = "view-updated";
const SHOW_EVENT: &str = "bezel-show";
const STEP_EVENT: &str = "bezel-step";

/// The real bezel visibility at dispatch time: the frontend is the only
/// source of truth for whether the bezel overlay is on screen.
fn bezel_visible(app: &AppHandle<tauri::Wry>) -> bool {
    app.get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false))
        .unwrap_or(false)
}

fn run_locked<F>(app: &AppHandle<tauri::Wry>, route: F)
where
    F: FnOnce(&mut keyrouter::Core) -> Vec<keyrouter::Action>,
{
    let actions = {
        let router = app.state::<crate::RouterCell>();
        let mut core = router.0.lock().unwrap_or_else(|e| e.into_inner());
        route(&mut core)
    };
    // Execute with the core lock released: the executor touches the window
    // event loop and must not serialize behind (or under) the router lock.
    execute_actions(app, &actions);
}

/// The shortcut/portal dispatch entry point: snapshot the bezel, run the
/// role through the router core, execute with the core lock released.
/// The Windows skip-while-visible rule for shortcut-sourced roles lives in
/// the router core (ShortcutPolicy), not here.
pub(crate) fn dispatch_role(app: &AppHandle<tauri::Wry>, role: keyrouter::Role) {
    let bezel_visible = bezel_visible(app);
    run_locked(app, |core| core.role(role, bezel_visible));
}

/// The key-stream dispatch entry point: translate the raw event, snapshot
/// the real window/search state, run the core, execute.
pub(crate) fn dispatch_key(app: &AppHandle<tauri::Wry>, event: KeyEvent) {
    let keyhook::KeyEvent { is_press, vk } = event;
    #[cfg(debug_assertions)]
    crate::state::debug_file_log(
        app,
        &format!("keypress event: press={} vk={vk:#06x}", is_press),
    );

    let Some(code) = key_from_vk(vk) else {
        return;
    };
    let bezel_visible = bezel_visible(app);
    let searching = bezel_visible && app.state::<AppState>().view().searching;
    run_locked(app, |core| {
        // The chord uses-ctrl fact is a run-time settings value; refresh it
        // before the ctrl-up event that would consult it.
        if matches!(code, keyrouter::Key::Modifier(keyrouter::Modifier::Ctrl)) && !is_press {
            core.set_chord_uses_ctrl(chord_uses_ctrl(&app.state::<crate::settings::Settings>()));
        }
        core.key(keyrouter::KeyInput {
            code,
            is_press,
            bezel_visible,
            searching,
        })
    });
}

/// Whether the configured chord is a ctrl-flavoured chord: the ctrl keyup
/// falls through as the chord release only then.
fn chord_uses_ctrl(settings: &crate::settings::Settings) -> bool {
    settings
        .hotkey
        .to_lowercase()
        .split('+')
        .any(|t| matches!(t.trim(), "ctrl" | "control" | "cmd" | "command"))
}

/// Adapter: daemon/hook stream event → router input. The vk modules are
/// identical across platforms, so one mapping serves all.
fn key_from_vk(vk: u32) -> Option<keyrouter::Key> {
    use keyhook::vk;
    Some(match vk {
        vk::ESC => keyrouter::Key::Esc,
        vk::TAB => keyrouter::Key::Tab,
        vk::RETURN => keyrouter::Key::Return,
        vk::BACKSPACE => keyrouter::Key::Backspace,
        vk::SPACE => keyrouter::Key::Space,
        vk::LEFT => keyrouter::Key::Left,
        vk::UP => keyrouter::Key::Up,
        vk::RIGHT => keyrouter::Key::Right,
        vk::DOWN => keyrouter::Key::Down,
        vk::SHIFT_L | vk::SHIFT_R => keyrouter::Key::Modifier(keyrouter::Modifier::Shift),
        vk::CTRL_L | vk::CTRL_R => keyrouter::Key::Modifier(keyrouter::Modifier::Ctrl),
        // Values are the Windows virtual-key numeric space; every adapter
        // (daemon hook, mac placeholder, linux stub) maps into it.
        vk::ALT_L | vk::ALT_R | vk::LWIN => keyrouter::Key::Modifier(keyrouter::Modifier::Other),
        _ => {
            use keyrouter::Key;
            if let Some(letter) = vk::letter(vk) {
                Key::Letter(letter)
            } else {
                let digit = vk::digit(vk)?;
                Key::Digit(digit)
            }
        }
    })
}

pub(crate) fn emit_view(app: &tauri::AppHandle<tauri::Wry>, state: &AppState) {
    if let Some(window) = app.get_webview_window("main") {
        // The bezel is a fixed overlay: always centered before becoming visible
        let _ = window.center();
        let _ = window.emit(VIEW_EVENT, state.view());
    }
}

fn hide_main_window(app: &tauri::AppHandle<tauri::Wry>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

/// The paste seam: disarm the router core, then trigger the paste bridge.
/// Every paste entry point goes through here so the exactly-once rule
/// (ADR 0001) holds regardless of origin: chord release, webview Enter,
/// or the e2e release dispatch.
pub(crate) fn request_paste(app: &tauri::AppHandle<tauri::Wry>) {
    app.state::<crate::RouterCell>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .disarm();
    let paste_tx = app.state::<crate::PasteTx>().0.clone();
    let tx = paste_tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match tx {
        Some(tx) => {
            let _ = tx.send(());
        }
        None => log::warn!("paste bridge trigger unavailable; paste dropped"),
    }
}

fn open_bezel(app: &tauri::AppHandle<tauri::Wry>, state: &AppState) {
    if let Some(window) = app.get_webview_window("main") {
        #[cfg(target_os = "windows")]
        crate::capture_foreground();
        let _ = window.emit(SHOW_EVENT, ());
        emit_view(app, state);
        window.show().ok();
        #[cfg(target_os = "macos")]
        window.set_focus().ok();
        // Linux bezel keys live in the webview (Flycut model):
        // the bezel must take focus so the webview's key
        // handlers drive digits/arrows/Enter — there is no
        // global hook on Linux.
        #[cfg(target_os = "linux")]
        window.set_focus().ok();
    }
}

/// What happens for each action. Deliberately thin: all state
/// decisions live in the router core.
pub(crate) fn execute_actions(app: &tauri::AppHandle<tauri::Wry>, actions: &[keyrouter::Action]) {
    if actions.is_empty() {
        return;
    }
    let state = app.state::<AppState>();
    for action in actions {
        match action {
            keyrouter::Action::OpenBezel => open_bezel(app, &state),
            keyrouter::Action::Cycle => {
                if let Some(window) = app.get_webview_window("main") {
                    state.step_back();
                    let _ = window.emit(STEP_EVENT, ());
                    emit_view(app, &state);
                }
            }
            keyrouter::Action::HideBezel => hide_main_window(app),
            keyrouter::Action::EmitView => emit_view(app, &state),
            keyrouter::Action::RequestPaste => request_paste(app),
            keyrouter::Action::ToggleSearch => {
                let _ = state.toggle_search();
            }
            keyrouter::Action::ClearSearch => {
                state.clear_search();
            }
            keyrouter::Action::PushSearch(c) => {
                let _ = state.push_search_char(*c);
            }
            keyrouter::Action::PopSearch => {
                let _ = state.pop_search_char();
            }
            keyrouter::Action::StepBack => state.step_back(),
            keyrouter::Action::StepForward => state.step_forward(),
            keyrouter::Action::Jump(n) => state.jump(*n),
            keyrouter::Action::Favorite => {
                let _ = state.favorite_selected();
            }
            keyrouter::Action::Save { with_shift } => {
                match state.save_selected_to_file(*with_shift) {
                    Some(path) => log::info!("clipping saved: {}", path.display()),
                    None => log::error!("clipping save failed"),
                }
            }
            keyrouter::Action::ToggleStore => {
                let _ = state.toggle_store();
            }
        }
    }
}

// ── Flycut-style focused bezel: the WEBVIEW owns bezel keys while focused ──
// The frontend invokes these by command-name string; each translates the
// webview key into a router action and hands it to the executor — the one
// place each action gets meaning — so the webview path and the key-stream
// path stay identical by construction.

use crate::Action;

#[tauri::command]
pub fn cancel_bezel(app: AppHandle) {
    execute_actions(&app, &[Action::HideBezel]);
}

#[tauri::command]
pub fn bezel_step(app: AppHandle, direction: String) {
    let step = if direction == "forward" {
        Action::StepForward
    } else {
        Action::StepBack
    };
    execute_actions(&app, &[step, Action::EmitView]);
}

#[tauri::command]
pub fn bezel_jump(app: AppHandle, digit: usize) {
    execute_actions(&app, &[Action::Jump(digit), Action::EmitView]);
}

#[tauri::command]
pub fn bezel_search_toggle(app: AppHandle) {
    execute_actions(&app, &[Action::ToggleSearch, Action::EmitView]);
}

#[tauri::command]
pub fn bezel_search_char(app: AppHandle, ch: String) {
    match ch.chars().next() {
        Some(c) => execute_actions(&app, &[Action::PushSearch(c), Action::EmitView]),
        None => execute_actions(&app, &[Action::EmitView]),
    }
}

#[tauri::command]
pub fn bezel_search_back(app: AppHandle) {
    execute_actions(&app, &[Action::PopSearch, Action::EmitView]);
}

/// Enter in the focused bezel: paste through the shared bridge (clipboard
/// write + paste simulation + hide). Identical to the chord-release path.
#[tauri::command]
pub fn paste_selected(app: AppHandle) {
    request_paste(&app);
}
