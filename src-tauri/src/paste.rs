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

use crate::pasteplan::{self, PasteVerdict};
use crate::state::HistoryItem;
use tauri::Manager;

/// ms the restore waits after the injected keystroke, where no read
/// evidence exists (macOS, linux): a calibrated timer — windows waits on
/// real read evidence instead (`paste_read_settle`).
#[cfg(not(target_os = "windows"))]
const RESTORE_SETTLE_MS: u64 = 400;

/// The settle before a clipboard restore: windows polls for the paste
/// target's read completion (a clipboard read must open the clipboard —
/// `GetOpenClipboardWindow` names its window), restoring the instant the
/// read finishes; other platforms fall back to the calibrated timer.
/// Both paths are bounded: a target that never reads keeps the
/// transcript on the clipboard until the cap.
fn paste_read_settle() {
    #[cfg(target_os = "windows")]
    {
        wait_for_paste_read(PASTE_READ_CAP_MS);
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::thread::sleep(std::time::Duration::from_millis(RESTORE_SETTLE_MS));
    }
}

/// How long a read evidence never arrives before restoring anyway (the
/// pathological paste target that processes the keystroke slower than
/// this still races the restore — no fixed wait closes that, the field
/// consensus is that a cap is the honest bound).
#[cfg(target_os = "windows")]
const PASTE_READ_CAP_MS: u64 = 2500;

#[cfg(target_os = "windows")]
fn wait_for_paste_read(cap_ms: u64) {
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::DataExchange::GetOpenClipboardWindow;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    let me = std::process::id();
    let start = Instant::now();
    // the observation starts immediately: a fast paste target reads the
    // clipboard within milliseconds of the injected keystroke, and any
    // grace sleep past that read is a slow restore for everyone. Foreign
    // reads observed here are readers of the transcript itself (the
    // paste target, or a history manager), not bystanders.
    // a clipboard read's open/close cycle can be sub-millisecond: the
    // first stretch spins without sleeping so a fast reader's open
    // window is still sampled; the tail backs off to a gentle cadence
    let tight_until = Duration::from_millis(600);
    let expired = || start.elapsed().as_millis() >= u128::from(cap_ms);
    while !expired() {
        let Ok(hwnd) = (unsafe { GetOpenClipboardWindow() }) else {
            // an open call that errors names no reader: wait and resample
            std::thread::sleep(Duration::from_millis(2));
            continue;
        };
        if hwnd != HWND::default() {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            // a foreign reader holds the clipboard open: its read
            // completes when the clipboard closes again — restore right
            // behind it. This process's own readers (the capture poller)
            // are excluded: they never read the delivery's paste.
            if pid != me {
                while !expired() {
                    match unsafe { GetOpenClipboardWindow() } {
                        Ok(busy) if busy == HWND::default() => {
                            return; // the read finished; the restore lands now
                        }
                        Err(_) => return,
                        _ => {}
                    }
                    if start.elapsed() < tight_until {
                        // spin through the open phase: close detection
                        // must not sleep past a fast reader's tail
                    } else {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                return;
            }
        }
        if start.elapsed() >= tight_until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn read_clipboard_text(app: &tauri::AppHandle<tauri::Wry>) -> Option<String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().read_text().ok().filter(|t| !t.is_empty())
}

/// The production effects adapter: the real window, clipboard, store and
/// diagnostics behind the plan runner's trait.
struct TauriPlanEffects<'a> {
    app: &'a tauri::AppHandle<tauri::Wry>,
}

impl pasteplan::PlanEffects for TauriPlanEffects<'_> {
    fn hide(&mut self, verdict: &PasteVerdict) {
        crate::diag::app_log(self.app, "bridge: paste plan step: hide");
        // hide first so focus returns to the app the user came from
        hide_main_window(
            self.app,
            if verdict == &PasteVerdict::NoSelection {
                "bridge-hide-none"
            } else {
                "bridge-hide"
            },
        );
    }

    fn write(
        &mut self,
        item: &HistoryItem,
        mode: pasteplan::WriteMode,
        suppress_capture: bool,
    ) -> pasteplan::WriteOutcome {
        crate::diag::app_log(
            self.app,
            &format!(
                "bridge: pasting item {:?} ({}, capture {})",
                item.content,
                match mode {
                    pasteplan::WriteMode::Recorded => "recorded",
                    pasteplan::WriteMode::Concealed => "concealed",
                },
                if suppress_capture {
                    "suppressed"
                } else {
                    "recorded"
                }
            ),
        );
        let outcome = write_selected_item(self.app, item, mode, suppress_capture);
        if mode == pasteplan::WriteMode::Concealed {
            crate::diag::app_log(
                self.app,
                &format!("bridge: concealed write shape: {}", conceal_receipt()),
            );
        }
        log::info!("paste write outcome: {outcome:?}");
        outcome
    }

    fn inject(&mut self) -> bool {
        inject_paste(self.app)
    }

    fn inject_dictation(&mut self) -> bool {
        // The delivery targets the app focused right now: the pill never
        // takes focus, so the foreground at delivery is the take's own
        // paste address. The bezel's captured-foreground restore would rip
        // focus to whatever window the last bezel open remembered
        // (windows-specific seam; see paste_win::send_ctrl_v).
        #[cfg(target_os = "windows")]
        {
            let result = crate::hotkey_registry::suppress_during_injection(
                self.app,
                crate::paste_win::send_ctrl_v,
            );
            crate::diag::app_log(
                self.app,
                &format!("bridge: dictation delivery inject: {result:?}"),
            );
            result.is_ok()
        }
        #[cfg(not(target_os = "windows"))]
        {
            inject_paste(self.app)
        }
    }

    fn clipboard_snapshot(&mut self) -> Option<String> {
        use tauri_plugin_clipboard_manager::ClipboardExt;
        let snapshot = self
            .app
            .clipboard()
            .read_text()
            .ok()
            .filter(|text| !text.is_empty());
        log::info!(
            "dictation delivery: pre-paste clipboard snapshot {}",
            match &snapshot {
                Some(text) => format!("{} chars", text.len()),
                None => "absent (no readable text)".into(),
            }
        );
        snapshot
    }

    fn restore_clipboard(&mut self, snapshot: Option<&str>, expected: &str) {
        let Some(snapshot) = snapshot else {
            log::info!(
                "dictation delivery: no pre-paste text to restore; the transcript stays on the clipboard"
            );
            return;
        };
        // the paste target reads the clipboard some time after the
        // injected keystroke, and a restore that lands first pastes the
        // pre-dictation content instead of the transcript: the settle
        // waits for the platform's read evidence (windows) or the
        // calibrated timer everywhere else
        paste_read_settle();
        let state = self.app.state::<crate::AppState>();
        // skip-on-change guard: a clipboard that moved on since the write
        // is the user's own fresh copy — restoring would clobber it, so
        // the transcript gracefully lost its seat instead
        let current = read_clipboard_text(self.app);
        if current.as_deref() != Some(expected) {
            log::info!(
                "dictation delivery: restore skipped, the clipboard changed since the write ({} chars now)",
                current.as_ref().map_or(0, |t| t.len())
            );
            crate::diag::app_log(
                self.app,
                "bridge: clipboard restore skipped (clipboard changed since the write)",
            );
            return;
        }
        // the restored content must not replay as new history: the same
        // self-paste marks that suppress this app's own writes suppress
        // the restore's write
        state.mark_self_paste(snapshot);
        let outcome = write_text_retrying(self.app, snapshot);
        log::info!(
            "dictation delivery: pre-paste clipboard restored: {}",
            outcome
                .as_ref()
                .map_or_else(|e| e.to_string(), |_| "ok".to_string())
        );
        crate::diag::app_log(
            self.app,
            &format!(
                "bridge: pre-paste clipboard restored ({}, {} chars)",
                outcome.as_ref().map(|_| "ok").unwrap_or("write failed"),
                snapshot.len()
            ),
        );
    }

    fn promote(&mut self) {
        let state = self.app.state::<crate::AppState>();
        state.promote_pasted();
        log::debug!("promoted pasted clip to top");
        crate::diag::app_log(self.app, "bridge: paste plan step: promote");
    }

    fn hide_dictation(&mut self) {
        // the pill is the dictation surface (window label "dictation");
        // absent until the pill slice lands, its absence is a no-op
        crate::diag::app_log(self.app, "bridge: paste plan step: hide dictation surface");
        if let Some(window) = self.app.get_webview_window("dictation") {
            let _ = window.hide();
        }
    }
}

/// Executes the plan for the given selection (or the no-selection branch
/// when `None`), and publishes the verdict's one consequence: clear the
/// search and emit the view — the one emit rule. Must run off the main
/// thread on macOS except where hopped explicitly below.
pub(crate) fn run_paste(app: &tauri::AppHandle<tauri::Wry>, item: Option<HistoryItem>) {
    if item.is_none() {
        log::warn!("paste bridge: nothing selected");
    }
    let state = app.state::<crate::AppState>();
    let move_to_top = app
        .state::<crate::settings::SettingsCell>()
        .with(|s| s.move_pasted_to_top);
    let plan = pasteplan::PastePlan::plan(item, move_to_top);
    let verdict = pasteplan::run(plan, &mut TauriPlanEffects { app });
    report_verdict(app, &verdict);
    // The one emit rule: these mutations publish their own snapshot.
    state.clear_search();
    crate::executor::emit_view(app, &state);
}

/// The dictation plan's production entry (spec #193, ticket #195):
/// delivers a polished transcript into the focused app. No bezel state to
/// clear and no view emit — the only store-affecting path here is the
/// recorded write, whose own capture publishes its snapshot; the
/// dictation store records through its own module.
pub(crate) fn run_dictation_delivery(
    app: &tauri::AppHandle<tauri::Wry>,
    text: String,
) -> PasteVerdict {
    // entry receipt on stdout (log::info, not app_log): the view log gets
    // wiped mid-e2e, so a delivery that stops before its write must still
    // name itself in the archived log
    log::info!(
        "dictation delivery: entry (conceal gate pending, {} chars)",
        text.len()
    );
    let conceal = !app
        .state::<crate::settings::SettingsCell>()
        .with(|s| s.dictation_keep_in_history);
    log::info!("dictation delivery: conceal={conceal}, planning the paste");
    let plan = pasteplan::PastePlan::dictation_plan(text, conceal);
    let verdict = pasteplan::run(plan, &mut TauriPlanEffects { app });
    report_verdict(app, &verdict);
    verdict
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
        if let (Some(chip), Ok(mut s)) = (chip, status_cell(app).lock()) {
            s.paste = Some(chip.into());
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

/// Writes the selection to the clipboard (text or image) and reports the
/// write's outcome to the plan. `suppress_capture` decides the self-paste
/// mark (this app's capture poller skipping the write): bezel pastes and
/// concealed dictation writes suppress; a recorded dictation write with
/// keep-in-history on stays unmarked so the poller ingests it (decision
/// #183) — that recording is exactly the "plain recorded write".
fn write_selected_item(
    app: &tauri::AppHandle<tauri::Wry>,
    item: &HistoryItem,
    mode: pasteplan::WriteMode,
    suppress_capture: bool,
) -> pasteplan::WriteOutcome {
    use pasteplan::WriteOutcome;
    use tauri_plugin_clipboard_manager::ClipboardExt;

    let state = app.state::<crate::AppState>();
    match &item.kind {
        crate::state::ItemKind::Text => {
            // the self-paste mark names content that the poller must
            // skip: a mark placed after the verified write leaves the
            // poller a window between the OS write landing and the mark
            // (capture.rs polls on its own thread), so a suppressing
            // mark goes in before the write — inert within its short
            // window and harmless when the subsequent write fails
            if suppress_capture {
                state.mark_self_paste(&item.content);
            }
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
                None => match mode {
                    pasteplan::WriteMode::Recorded => write_text_retrying(app, &item.content),
                    pasteplan::WriteMode::Concealed => write_concealed_text(&item.content),
                },
            };
            // the suppressing mark went in before the write; an
            // unsuppressed write (dictation with keep-in-history on)
            // relies on the poller recording it, so it never gets marked
            match result {
                Ok(()) => WriteOutcome::Ok,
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
            if suppress_capture {
                state.mark_self_paste(&item.content);
            }
            match app.clipboard().write_image(&clipboard_image) {
                Ok(()) => WriteOutcome::Ok,
                Err(e) => {
                    log::error!("image paste: clipboard write failed: {e}");
                    WriteOutcome::Failed
                }
            }
        }
    }
}

/// windows clipboard writes fail transiently when another process holds
/// the clipboard open at the write (the e2e beat server, the mirror
/// target's pump, our own poller — any of them): SetClipboardData loses
/// to the holder and the plain write reports "Could not place the
/// specified text". A short retry sequence turns the collision into a
/// delay; every attempt re-opens the clipboard fresh.
fn write_text_retrying(app: &tauri::AppHandle<tauri::Wry>, text: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use tauri_plugin_clipboard_manager::ClipboardExt;
        let mut last_error = String::from("no write attempt");
        for attempt in 0..4 {
            match app.clipboard().write_text(text.to_owned()) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last_error = e.to_string();
                    if attempt < 3 {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                }
            }
        }
        Err(last_error)
    }
    #[cfg(not(target_os = "windows"))]
    {
        use tauri_plugin_clipboard_manager::ClipboardExt;
        app.clipboard()
            .write_text(text.to_owned())
            .map_err(|e| e.to_string())
    }
}

/// Writes a text/html + plain-text pair in one operation (macOS: set both/// pasteboard flavors; Windows: CF_UNICODETEXT plus the "HTML Format"
/// registered format; Linux: the text/html MIME beside plain text). Used
/// for paste-back of HTML-flavored captures.
fn write_rich_clipboard(text: &str, html: &str) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_html(html, Some(text)))
        .map_err(|e| e.to_string())
}

/// Writes plain text with the clipboard-history-manager skip markers set
/// (decision #183): macOS sets `org.nspasteboard.ConcealedType`
/// (arboard's exclude_from_history), Windows sets the exclude-from-history formats
/// (arboard's exclude_from_history; the same write excludes cloud sync
/// and monitoring, which is the right posture for speech). Off Linux
/// arboard carries no conceal support, so the write lands plain — the
/// platform's external history managers have no portable skip convention,
/// and this app's own capture poller still skips through the self-paste
/// mark.
fn write_concealed_text(text: &str) -> Result<(), String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("concealed clipboard open: {e}"))?;
    #[cfg(target_os = "macos")]
    {
        use arboard::SetExtApple;
        clipboard
            .set()
            .exclude_from_history()
            .text(text.to_owned())
            .map_err(|e| format!("concealed write: {e}"))
    }
    #[cfg(target_os = "windows")]
    {
        use arboard::SetExtWindows;
        clipboard
            .set()
            .exclude_from_monitoring()
            .exclude_from_cloud()
            .exclude_from_history()
            .text(text.to_owned())
            .map_err(|e| format!("concealed write: {e}"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        clipboard
            .set_text(text.to_owned())
            .map_err(|e| format!("plain write (concealment unavailable on this platform): {e}"))
    }
}

/// The conceal shape this platform's write applied, for the delivery
/// receipt the e2e beats assert (the restore wipes the pasteboard marker
/// formats shortly after delivery, so the live pasteboard read races).
fn conceal_receipt() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macOS ConcealedType marker set"
    }
    #[cfg(target_os = "windows")]
    {
        "windows history/cloud/monitor-exclusion markers set"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "plain write (concealment unavailable on this platform)"
    }
}

/// The paste injection, per platform; `true` means the target app
/// received the paste.
#[allow(unused_variables)]
fn inject_paste(app: &tauri::AppHandle<tauri::Wry>) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::sync::mpsc;
        // who holds keyboard focus at paste time — the paste
        // must be addressed without guessing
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
        // No focus restore here either: the bezel's Hide step already ran,
        // and the delivery addresses whatever app holds focus after the
        // hide — the same discipline the macOS path documents ("the paste
        // goes to whatever the window server hands focus to"). The
        // captured-foreground restore is the tool that rips focus, and a
        // stale capture pastes into the wrong app; if Windows keeps bezel
        // focus through the hide, the e2e bezel legs expose it immediately
        // (the chord lands in the hidden bezel; readback stays empty).
        let result =
            crate::hotkey_registry::suppress_during_injection(app, crate::paste_win::send_ctrl_v);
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
    // focus to after the app hides itself — no remembered snapshot: on CI
    // runners an invisible session re-activates itself every few hundred
    // ms, so racing a snapshot against it flips the paste address.
    // window.hide() only orders the window out; macOS keeps the app
    // active, so hide the whole application.
    unsafe {
        use objc2::MainThreadMarker;
        // the paste hop is already on the main thread (paste.rs bridge)
        objc2_app_kit::NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
            .hide(None);
    }
    // Deterministic focus handoff: wait (bounded) until this process is
    // no longer the frontmost application, then send Cmd+V into the app
    // that holds focus. Each cycle consults the pure handoff decision in
    // pasteplan (still-frontmost waits, a settled holder names the
    // paste address, a blip the mirror re-asserts keeps waiting).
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
