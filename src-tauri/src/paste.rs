//! The paste path: everything that happens between "a paste was requested"
//! and "the target app received it", behind one entry point.
//!
//! Order is fixed: hide the window first so focus returns to the app the
//! user came from, then write the clipboard, then inject the paste, then
//! notify the frontend and update history state.
//!
//! `executor::request_paste` is the seam that triggers this module (through
//! the paste-bridge thread in lib.rs); per-platform injection details for
//! Windows and Linux live in paste_win.rs and platform.rs respectively.

use crate::state::HistoryItem;
use tauri::{Emitter, Manager};

pub(crate) const PASTE_EVENT: &str = "paste-selected";

/// Runs the whole paste for the given selection (or the no-selection branch
/// when `None`): hide, clipboard write, platform injection, frontend emit,
/// promote-if-configured, then search clear. Must run off the main thread
/// on macOS except where hopped explicitly below.
pub(crate) fn run_paste(app: &tauri::AppHandle<tauri::Wry>, item: Option<HistoryItem>) {
    let state = app.state::<crate::AppState>();
    match item {
        Some(item) => {
            log::info!(
                "pasting item: {:?} ({} bytes)",
                item.content.chars().take(40).collect::<String>(),
                item.content.len()
            );
            crate::state::debug_file_log(app, &format!("bridge: pasting item {:?}", item.content));
            // hide first so focus returns to the app the
            // user came from, then send Ctrl+V there
            hide_main_window(app, "bridge-hide");
            write_selected_item(app, &item);
            // the paste simulation itself: mac runs it on the
            // main thread (enigo touches HIToolbox input-source
            // state, which asserts the main queue and segfaults
            // from a worker thread)
            #[cfg(target_os = "macos")]
            {
                use std::sync::mpsc;
                let (tx, rx) = mpsc::channel::<Result<(), String>>();
                if let Err(e) = app.run_on_main_thread(move || {
                    let _ = tx.send(simulate_paste());
                }) {
                    log::error!("main-thread paste hop failed: {e}");
                }
                let result = rx
                    .recv()
                    .unwrap_or_else(|e| Err(format!("paste recv: {e}")));
                crate::state::debug_file_log(
                    app,
                    &format!("bridge: clipboard write done, pasting: {result:?}"),
                );
            }
            #[cfg(target_os = "windows")]
            crate::state::debug_file_log(
                app,
                &format!(
                    "bridge: clipboard write done, pasting: {:?}",
                    crate::paste_win::restore_and_send_ctrl_v()
                ),
            );
            #[cfg(target_os = "linux")]
            match crate::platform::linux::paste_back() {
                Ok(mechanism) => log::info!("paste-back sent via {mechanism}"),
                Err(e) => {
                    // The clipboard write already landed:
                    // the item is ready for a manual
                    // Ctrl+V; the status chip explains the
                    // missing key-injection helper.
                    log::error!("paste-back failed: {e}");
                    if let Ok(mut s) = status_cell(app).lock() {
                        s.paste = Some("unavailable".into());
                    }
                }
            }
            let _ = app.emit(PASTE_EVENT, ());
            if app.state::<crate::settings::Settings>().move_pasted_to_top {
                app.state::<crate::AppState>().promote_pasted();
                log::debug!("promoted pasted clip to top");
            }
        }
        None => {
            log::warn!("paste bridge: nothing selected");
            hide_main_window(app, "bridge-hide-none");
        }
    }
    state.clear_search();
}

/// Hide the bezel window for a paste (mac hops to the main thread; HIToolbox
/// show/hide/focus asserts the main queue and segfaults from a worker).
fn hide_main_window(app: &tauri::AppHandle<tauri::Wry>, op: &'static str) {
    #[cfg(target_os = "macos")]
    crate::with_main_window(app, op, |window| {
        let _ = window.hide();
    });
    #[cfg(not(target_os = "macos"))]
    {
        let _ = op;
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.hide();
        }
    }
}

#[cfg(target_os = "linux")]
fn status_cell(app: &tauri::AppHandle<tauri::Wry>) -> crate::platform::StatusCell {
    use std::ops::Deref;
    let s = app.state::<crate::platform::StatusCell>();
    s.deref().clone()
}

/// Writes the selection to the clipboard (text or image) and marks it as
/// paste performed by this app, so the clipboard watcher skips it.
fn write_selected_item(app: &tauri::AppHandle<tauri::Wry>, item: &HistoryItem) {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    let state = app.state::<crate::AppState>();
    match &item.kind {
        crate::state::ItemKind::Text => {
            state.mark_self_paste(&item.content);
            app.clipboard()
                .write_text(item.content.clone())
                .map_err(|e| {
                    log::error!("failed to write clipboard: {e}");
                })
                .ok();
        }
        crate::state::ItemKind::Image { file, .. } => {
            let Some(path) = state.image_path(file) else {
                log::error!("image paste: images dir unknown for {file}");
                return;
            };
            let decoded = match image::open(&path) {
                Ok(img) => image::DynamicImage::into_rgba8(img),
                Err(e) => {
                    log::error!("image paste: decode failed: {e}");
                    return;
                }
            };
            let (width, height) = (decoded.width(), decoded.height());
            state.mark_self_paste(&item.content);
            let clipboard_image = tauri::image::Image::new_owned(decoded.into_raw(), width, height);
            let _ = app.clipboard().write_image(&clipboard_image).map_err(|e| {
                log::error!("image paste: clipboard write failed: {e}");
            });
        }
    }
}

#[cfg(target_os = "macos")]
fn simulate_paste() -> Result<(), String> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    let mut enigo = Enigo::new(&Settings::default()).map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    let modifier = Key::Meta;
    #[cfg(not(target_os = "macos"))]
    let modifier = Key::Control;

    // The user may still hold Shift; release it so the paste isn't
    // interpreted as a selection.
    let _ = enigo.key(Key::Shift, Direction::Release);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(modifier, Direction::Press);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(Key::Unicode('v'), Direction::Click);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(modifier, Direction::Release);
    Ok(())
}
