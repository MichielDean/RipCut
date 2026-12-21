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
use tauri::Manager;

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
            crate::diag::app_log(app, &format!("bridge: pasting item {:?}", item.content));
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
                // who holds keyboard focus at paste time — the artifact
                // must answer this without guessing (run 50133346494:
                // paste Ok yet readback empty)
                let pre_focus = crate::capture::frontmost_process();
                crate::diag::app_log(app, &format!("bridge: focus before paste: {:?}", pre_focus));
                let (tx, rx) = mpsc::channel::<Result<(), String>>();
                if let Err(e) = app.run_on_main_thread(move || {
                    let _ = tx.send(simulate_paste());
                }) {
                    log::error!("main-thread paste hop failed: {e}");
                }
                let result = rx
                    .recv()
                    .unwrap_or_else(|e| Err(format!("paste recv: {e}")));
                crate::diag::app_log(
                    app,
                    &format!("bridge: clipboard write done, pasting: {result:?}"),
                );
                let post_focus = crate::capture::frontmost_process();
                crate::diag::app_log(app, &format!("bridge: focus after paste: {:?}", post_focus));
            }
            #[cfg(target_os = "windows")]
            crate::diag::app_log(
                app,
                &format!(
                    "bridge: clipboard write done, pasting: {:?}",
                    crate::suppress_hotkeys_during_injection(
                        app,
                        crate::paste_win::restore_and_send_ctrl_v
                    )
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
            if app
                .state::<crate::settings::SettingsCell>()
                .with(|s| s.move_pasted_to_top)
            {
                app.state::<crate::AppState>().promote_pasted();
                log::debug!("promoted pasted clip to top");
            }
        }
        None => {
            log::warn!("paste bridge: nothing selected");
            hide_main_window(app, "bridge-hide-none");
        }
    }
    // The one emit rule: these mutations publish their own snapshot.
    state.clear_search();
    crate::executor::emit_view(app, &state);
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
            let result = match &item.html {
                // Rich paste-back: write the text/html flavor beside the
                // plain text in one operation so rich-text targets keep
                // the formatting (the arboard write sets the plain flavor
                // as the alt text on every platform).
                Some(html) => write_rich_clipboard(&item.content, html).or_else(|e| {
                    log::warn!("rich clipboard write failed ({e}); falling back to plain text");
                    app.clipboard()
                        .write_text(item.content.clone())
                        .ok()
                        .ok_or_else(|| "plain fallback failed".into())
                }),
                None => match app.clipboard().write_text(item.content.clone()) {
                    Ok(()) => Ok(()),
                    Err(e) => Err(e.to_string()),
                },
            };
            if let Err(e) = result {
                log::error!("failed to write clipboard: {e}");
            }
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

/// Writes a text/html + plain-text pair in one operation (macOS: set both
/// pasteboard flavors; Windows: CF_UNICODETEXT plus the "HTML Format"
/// registered format; Linux: the text/html MIME beside plain text). Used
/// for paste-back of HTML-flavored captures.
fn write_rich_clipboard(text: &str, html: &str) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_html(html, Some(text)))
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn simulate_paste() -> Result<(), String> {
    // Flycut model: the paste goes to whatever app the window server hands
    // focus to after the app hides itself -- no remembered snapshot: on CI
    // runners an invisible session re-activates itself every few hundred
    // ms, and racing a snapshot against it flips the paste address
    // non-deterministically (four e2e artifacts). Let the handoff settle;
    // deliver into the app that ACTUALLY holds focus.
    // window.hide() only orders the window out; macOS keeps the app
    // active (frontmost sat on ripcut through whole pastes in the
    // artifacts), so hide the whole application.
    unsafe {
        use objc2::MainThreadMarker;
        // the paste hop is already on the main thread (paste.rs bridge)
        objc2_app_kit::NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
            .hide(None);
    }
    // Deterministic focus handoff: wait (bounded) until this process is
    // no longer the frontmost application, then send Cmd+V into the app
    // that holds focus -- targeted, exactly like the proven osascript
    // dispatch.
    use objc2_app_kit::NSWorkspace;
    let me = std::process::id() as i32;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let mut handoff: Option<i32> = None;
    loop {
        let front_pid = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            NSWorkspace::sharedWorkspace().frontmostApplication()
        }))
        .ok()
        .flatten()
        .map(|a| unsafe { a.processIdentifier() });
        match front_pid {
            // still us: keep waiting for the handoff
            Some(pid) if pid == me => {
                if std::time::Instant::now() >= deadline {
                    crate::diag::tap_log("paste: focus handoff timed out (still frontmost)");
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            // handed off: confirm the holder is stable (a Terminal blip
            // can win a single beat; the mirror target re-asserts itself
            // every beat and settles) before naming the paste address
            other => {
                if other.is_none() {
                    crate::diag::tap_log("paste: frontmost unreadable, pasting into unknown focus");
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(400));
                let settled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                    NSWorkspace::sharedWorkspace().frontmostApplication()
                }))
                .ok()
                .flatten()
                .map(|a| unsafe { a.processIdentifier() });
                if settled == Some(std::process::id() as i32) {
                    continue; // the app became active again mid-blip: wait again
                }
                handoff = settled.or(other);
                crate::diag::tap_log(&format!("paste: paste address (settled): {handoff:?}"));
                break;
            }
        }
    }
    crate::platform::flycut_paste(handoff)
}
