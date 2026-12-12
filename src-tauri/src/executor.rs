//! The executor: the one place each keyrouter::Action gets meaning.
//!
//! Route-emitted actions, webview bezel commands, and the tray all
//! interpret keys through the functions here. Deliberately thin: state
//! decisions live in the router core (keyrouter::Core); this module
//! performs what the router decided — the paste seam, the paste-bridge
//! trigger — once, behind one name.

use tauri::{Emitter, Manager};

use crate::keyrouter;
use crate::state::AppState;

const VIEW_EVENT: &str = "view-updated";
const SHOW_EVENT: &str = "bezel-show";
const STEP_EVENT: &str = "bezel-step";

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
    use tauri::Manager;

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
