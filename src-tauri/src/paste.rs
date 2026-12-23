//! The paste path's effects layer: everything that happens between "a
//! paste was requested" and "the target app received it", behind one
//! entry point.
//!
//! `pasteplan` decides the one plan (its ordered steps and verdict) before
//! any effect fires; this module executes it. Every verdict ends the same
//! way — search cleared, one view emit — and a non-Pasted verdict never
//! injects a paste and never promotes an entry (ADR 0003).
//!
//! `executor::request_paste` is the seam that triggers this module (through
//! the paste-bridge thread in lib.rs); per-platform injection details for
//! Windows and Linux live in paste_win.rs and platform.rs respectively.

use crate::pasteplan::{self, PasteVerdict, Step};
use crate::state::HistoryItem;
use tauri::Manager;

/// Executes the plan for the given selection (or the no-selection branch
/// when `None`), and publishes the verdict's one consequence: clear the
/// search and emit the view — the one emit rule. Must run off the main
/// thread on macOS except where hopped explicitly below.
pub(crate) fn run_paste(app: &tauri::AppHandle<tauri::Wry>, item: Option<HistoryItem>) {
    let state = app.state::<crate::AppState>();
    let move_to_top = app
        .state::<crate::settings::SettingsCell>()
        .with(|s| s.move_pasted_to_top);
    let plan = pasteplan::PastePlan::plan(item, move_to_top);
    let mut verdict = if plan.steps().iter().any(|s| matches!(s, Step::Write { .. })) {
        // a write step is pending: the verdict is provisional until the
        // write and inject steps report
        PasteVerdict::Pasted
    } else {
        log::warn!("paste bridge: nothing selected");
        PasteVerdict::NoSelection
    };
    let mut remaining = plan.steps().to_vec();
    while let Some((step, rest)) = remaining.split_first() {
        remaining = match step {
            // hide first so focus returns to the app the user came from
            Step::Hide => {
                crate::diag::app_log(app, "bridge: paste plan step: hide");
                hide_main_window(
                    app,
                    if verdict == PasteVerdict::NoSelection {
                        "bridge-hide-none"
                    } else {
                        "bridge-hide"
                    },
                );
                rest.to_vec()
            }
            // the write reports its outcome; the plan itself aborts
            // (to the search clear only) on any unverified write
            Step::Write { item } => {
                crate::diag::app_log(app, &format!("bridge: pasting item {:?}", item.content));
                let outcome = write_selected_item(app, item);
                log::info!("paste write outcome: {outcome:?}");
                let (rest, new_verdict) = pasteplan::after_write(&plan, outcome);
                verdict = new_verdict;
                rest
            }
            // the inject reports its own outcome: on failure the promote
            // step is dropped ("promote on Pasted only")
            Step::Inject => {
                let injected = inject_paste(app);
                let (rest, new_verdict) = pasteplan::after_inject(&plan, injected);
                verdict = new_verdict;
                rest
            }
            Step::Promote => {
                state.promote_pasted();
                log::debug!("promoted pasted clip to top");
                crate::diag::app_log(app, "bridge: paste plan step: promote");
                rest.to_vec()
            }
            // the search clear and the view emit run once, after the plan
            Step::ClearSearch => rest.to_vec(),
        };
    }
    report_verdict(app, &verdict);
    // The one emit rule: these mutations publish their own snapshot.
    state.clear_search();
    crate::executor::emit_view(app, &state);
}

/// Verdict reporting, per platform: on linux the status chip is the same
/// place every non-Pasted verdict surfaces; elsewhere the log carries it.
fn report_verdict(app: &tauri::AppHandle<tauri::Wry>, verdict: &PasteVerdict) {
    match verdict {
        PasteVerdict::Pasted | PasteVerdict::NoSelection => {}
        PasteVerdict::PasteBackUnavailable => {
            log::error!(
                "paste-back unavailable; the entry sits on the clipboard for a manual paste"
            )
        }
        PasteVerdict::WriteFailed => log::error!("paste aborted: the clipboard write failed"),
        PasteVerdict::MissingAsset => log::error!("paste aborted: the entry's image is missing"),
    }
    #[cfg(target_os = "linux")]
    {
        let chip = match verdict {
            PasteVerdict::Pasted | PasteVerdict::NoSelection => None,
            PasteVerdict::PasteBackUnavailable => Some("unavailable"),
            PasteVerdict::WriteFailed => Some("write failed"),
            PasteVerdict::MissingAsset => Some("missing asset"),
        };
        if let Some(chip) = chip {
            if let Ok(mut s) = status_cell(app).lock() {
                s.paste = Some(chip.into());
            }
        }
    }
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

/// Writes the selection to the clipboard (text or image), marks it as
/// pasted by this app so the clipboard watcher skips it, and reports the
/// write's outcome to the plan.
fn write_selected_item(
    app: &tauri::AppHandle<tauri::Wry>,
    item: &HistoryItem,
) -> pasteplan::WriteOutcome {
    use pasteplan::WriteOutcome;
    use tauri_plugin_clipboard_manager::ClipboardExt;

    let state = app.state::<crate::AppState>();
    match &item.kind {
        crate::state::ItemKind::Text => {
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
            // the self-paste marker names content that actually landed:
            // mark after the write is verified, never on a failure
            match result {
                Ok(()) => {
                    state.mark_self_paste(&item.content);
                    WriteOutcome::Ok
                }
                Err(e) => {
                    log::error!("failed to write clipboard: {e}");
                    WriteOutcome::Failed
                }
            }
        }
        crate::state::ItemKind::Image { file, .. } => {
            let Some(path) = state.image_path(file) else {
                log::error!("image paste: images dir unknown for {file}");
                return WriteOutcome::MissingAsset;
            };
            let decoded = match image::open(&path) {
                Ok(img) => image::DynamicImage::into_rgba8(img),
                Err(e) => {
                    log::error!("image paste: decode failed: {e}");
                    return WriteOutcome::MissingAsset;
                }
            };
            let (width, height) = (decoded.width(), decoded.height());
            let clipboard_image = tauri::image::Image::new_owned(decoded.into_raw(), width, height);
            match app.clipboard().write_image(&clipboard_image) {
                Ok(()) => {
                    state.mark_self_paste(&item.content);
                    WriteOutcome::Ok
                }
                Err(e) => {
                    log::error!("image paste: clipboard write failed: {e}");
                    WriteOutcome::Failed
                }
            }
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

/// The paste injection, per platform; `true` means the target app
/// received the paste.
#[allow(unused_variables)]
fn inject_paste(app: &tauri::AppHandle<tauri::Wry>) -> bool {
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
            return false;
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
        result.is_ok()
    }
    #[cfg(target_os = "windows")]
    {
        let result = crate::suppress_hotkeys_during_injection(
            app,
            crate::paste_win::restore_and_send_ctrl_v,
        );
        crate::diag::app_log(
            app,
            &format!("bridge: clipboard write done, pasting: {result:?}"),
        );
        result.is_ok()
    }
    #[cfg(target_os = "linux")]
    match crate::platform::linux::paste_back() {
        Ok(mechanism) => {
            log::info!("paste-back sent via {mechanism}");
            true
        }
        Err(e) => {
            log::error!("paste-back failed: {e}");
            false
        }
    }
}

#[cfg(target_os = "macos")]
fn simulate_paste() -> Result<(), String> {
    // The paste goes to whatever app the window server hands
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
    // dispatch. Each cycle consults the pure handoff decision in
    // pasteplan (still-frontmost waits, a settled holder names the
    // paste address, a blip the mirror re-asserts keeps waiting).
    use objc2_app_kit::NSWorkspace;
    let me = std::process::id() as i32;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        let front = probe_frontmost();
        let timed_out = std::time::Instant::now() >= deadline;
        let settled = if front.map_or(false, |pid| pid != me) {
            // a handed-off holder: confirm identity at the settle beat
            // (the blip may win a single beat while the mirror target
            // re-asserts itself every beat and settles)
            std::thread::sleep(std::time::Duration::from_millis(400));
            probe_frontmost()
        } else {
            None
        };
        match pasteplan::handoff_decision(me, front, settled, timed_out) {
            pasteplan::HandoffDecision::Address(pid) => {
                let address = Some(pid);
                crate::diag::tap_log(&format!("paste: paste address (settled): {address:?}"));
                return crate::platform::mac_paste_back(address);
            }
            pasteplan::HandoffDecision::Unknown => {
                crate::diag::tap_log("paste: frontmost unreadable, pasting into unknown focus");
                return crate::platform::mac_paste_back(None);
            }
            pasteplan::HandoffDecision::Timeout => {
                crate::diag::tap_log("paste: focus handoff timed out (still frontmost)");
                return crate::platform::mac_paste_back(None);
            }
            // no deliverable address this cycle: wait and probe again
            pasteplan::HandoffDecision::Probe => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn probe_frontmost() -> Option<i32> {
    use objc2_app_kit::NSWorkspace;
    // probe failures (a panicking workspace read) read as an unreadable
    // frontmost: the pure decision turns that into Unknown focus
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        NSWorkspace::sharedWorkspace().frontmostApplication()
    }))
    .ok()
    .flatten()
    .map(|a| unsafe { a.processIdentifier() })
}
