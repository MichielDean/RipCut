//! Clipboard capture: the OS-clipboard watcher. Reads text and images from
//! a small OS-clipboard port (`ClipSource`), deduplicates by content, skips
//! self-pastes, and pushes new clips into the store. State and image file
//! lifecycle live in `state.rs`; this module only reads and routes.

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use crate::state::{AppState, HistoryItem};

const POLL_INTERVAL: Duration = Duration::from_millis(400);

/// Raw RGBA pixel data straight off the clipboard, ready for
/// `AppState::capture_image`.
pub struct RawImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// macOS pasteboard privacy gate (macOS 15.4+): the system gates
/// programmatic general-pasteboard reads behind a per-app access behavior
/// (System Settings → Privacy & Security → Paste from Other Apps). The
/// first programmatic read under the gate triggers the system consent
/// alert; reads fail until the user allows access. Raw integer meanings
/// per AppKit's `NSPasteboardAccessBehavior`: 0 default (behaves like ask
/// on the general pasteboard), 1 ask, 2 always allow, 3 always deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum PasteboardAccess {
    /// Programmatic reads succeed without notification (always allow, or
    /// a pre-15.4 macOS with no gate).
    Granted,
    /// The gate will show the consent alert on the next programmatic read;
    /// reads fail until the user allows access, then capture resumes.
    Ask,
    /// The user denied programmatic access in System Settings: every read
    /// fails, so capture degrades to idle until access is re-enabled.
    Denied,
}

#[allow(dead_code)]
pub(crate) fn pasteboard_access_from_behavior(raw: i64) -> PasteboardAccess {
    match raw {
        2 => PasteboardAccess::Granted,
        3 => PasteboardAccess::Denied,
        _ => PasteboardAccess::Ask,
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn pasteboard_access() -> PasteboardAccess {
    use objc2::runtime::NSObjectProtocol;
    use objc2::sel;
    use objc2_app_kit::NSPasteboard;

    let pasteboard = NSPasteboard::generalPasteboard();
    if !pasteboard.respondsToSelector(sel!(accessBehavior)) {
        return PasteboardAccess::Granted;
    }
    pasteboard_access_from_behavior(pasteboard.accessBehavior().0 as i64)
}

/// Record the gate state across watcher cycles, logging each transition
/// once, and report whether raw pasteboard read attempts should run under
/// the current behavior. The consent alert itself is triggered by the
/// watcher's ordinary first read while the behavior is ask/default —
/// there is no separate request-access API (Apple: FB17587626) — so
/// logging here is what the user-visible flow ties to: macOS shows the
/// alert once at launch, and capture resumes if the user allows it.
#[allow(dead_code)]
pub(crate) fn gate_note(gate: &mut Option<PasteboardAccess>, access: PasteboardAccess) -> bool {
    if *gate != Some(access) {
        *gate = Some(access);
        match access {
            PasteboardAccess::Granted => log::info!("pasteboard access granted"),
            PasteboardAccess::Ask => log::info!(
                "pasteboard privacy gate active: macOS will ask to allow clipboard access on the next capture; capture resumes if the user allows it"
            ),
            PasteboardAccess::Denied => log::warn!(
                "pasteboard access denied: System Settings → Privacy & Security → Paste from Other Apps; clipboard capture paused until access is granted"
            ),
        }
    }
    !matches!(access, PasteboardAccess::Denied)
}

/// The OS-clipboard port the watcher is written against. Production wires
/// the tauri clipboard plugin (plus the macOS raw-flavor reads and
/// privacy-gate probe in the adapter); tests wire a mock.
pub trait ClipSource {
    fn read_text(&mut self) -> Result<String, String>;
    fn read_image(&mut self) -> Result<RawImage, String>;
    /// The rich clipboard flavor (text/html) alongside the plain text, when
    /// present. None keeps the capture plain; platforms without an HTML
    /// flavor degrade naturally to plain-text capture.
    fn read_html(&mut self) -> Option<String> {
        None
    }
    /// Raw pasteboard flavors (arboard reads only public.tiff; other
    /// flavors like public.png or legacy NeXT TIFF are read here).
    /// Returns None when the platform has no raw fallback.
    fn read_raw_image(&mut self) -> Option<RawImage> {
        None
    }
    /// The name of the process the clipboard content came from (the
    /// frontmost/focused app at read time), best-effort per platform.
    /// None when the platform cannot tell.
    fn source_process(&mut self) -> Option<String> {
        None
    }
    /// Whether the clipboard content currently carries a history-exclusion
    /// marker (the cross-manager conceal conventions: Windows
    /// ExcludeClipboardContentFromMonitorProcessing, the ns pasteboard
    /// ConcealedType type). A carrying write is invisible to clipboard
    /// history by definition, so the capture poller skips it instead of
    /// racing the 1.5 s self-paste mark window — a dictation write sits in
    /// the clipboard for many seconds after delivery, far past the window.
    /// Default false: platforms and tests without a marker read skip
    /// capture the mark-window way.
    fn carries_history_exclude(&mut self) -> bool {
        false
    }
    /// Rescue read after the in-process clipboard handle stops serving
    /// content (observed on CI linux runners: arboard's process-global X11
    /// backend answers "not available" after an ownership event, while a
    /// fresh-connection reader — xclip -o — reads the same selection
    /// fine). Returns None on platforms or situations without the
    /// subprocess reader; the poller counts failures and tries this once
    /// the failures look persistent.
    fn read_text_rescue(&mut self) -> Option<String> {
        None
    }
    /// Log macOS pasteboard-gate transitions once and report whether the
    /// watcher should keep attempting reads. Always allows on platforms
    /// without the gate.
    fn gate_image_attempts(&mut self, _gate: &mut Option<PasteboardAccess>) -> bool {
        true
    }
}

/// Production adapter: tauri clipboard plugin + macOS raw pasteboard reads.
pub struct TauriClip {
    app: AppHandle,
    /// arboard handle for the rich flavor (text/html). The clipboard plugin
    /// does not expose HTML reads, so this dedicated handle covers them on
    /// every platform (macOS public.html, Windows "HTML Format", Linux
    /// text/html). Created lazily; None until a clipboard session exists.
    html_board: Option<arboard::Clipboard>,
}

impl TauriClip {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            html_board: arboard::Clipboard::new().ok(),
        }
    }
}
/// Divergence diagnostic (env: RIPCUT_CAPTURE_DEBUG=1, linux only): a
/// fresh-connection subprocess read runs beside the in-process one for
/// the first N polls and logs disagreement — evidence for the CI-runner
/// deafness where the plugin path reads empty while a fresh reader sees
/// content (#220).
#[cfg(target_os = "linux")]
fn diagnose(plugin: &Result<String, String>, fresh: &Option<String>) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static POLLS: AtomicU32 = AtomicU32::new(0);
    if std::env::var_os("RIPCUT_CAPTURE_DEBUG").is_none() {
        return;
    }
    let n = POLLS.fetch_add(1, Ordering::Relaxed);
    if n >= 60 {
        return;
    }
    match (plugin, fresh) {
        (Ok(p), Some(f)) if f.trim() != p.trim() => {
            log::warn!(
                "capture diag #{n}: plugin=Ok({}B) fresh=Ok({}B) — DIVERGENT READERS",
                p.len(),
                f.len()
            );
        }
        (Ok(p), None) => {
            log::warn!("capture diag #{n}: plugin=Ok({}B) fresh=None", p.len());
        }
        (Err(e), Some(f)) => {
            log::warn!("capture diag #{n}: plugin=Err({e}) fresh=Ok({}B)", f.len());
        }
        (Ok(p), Some(f)) => {
            log::warn!(
                "capture diag #{n}: plugin=Ok({}B) fresh=Ok({}B)",
                p.len(),
                f.len()
            );
        }
        (Err(e), None) => {
            log::warn!("capture diag #{n}: plugin=Err({e}) fresh=None");
        }
    }
}

impl ClipSource for TauriClip {
    #[cfg(target_os = "linux")]
    fn read_text_rescue(&mut self) -> Option<String> {
        // A fresh connection to the X selection: the same reader shape the
        // e2e drivers rely on (`xclip -o`) while the in-process backend is
        // answering "not available". DISPLAY travels the environment the
        // app itself reads. Every non-reading outcome logs its facts (the
        // rescue failing is as diagnostic as it landing).
        use std::process::Command;
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| "<unset>".into());
        match Command::new("/usr/bin/xclip")
            .args(["-selection", "clipboard", "-out"])
            .output()
        {
            Ok(out) => {
                if out.status.success() && !out.stdout.is_empty() {
                    String::from_utf8(out.stdout).ok()
                } else {
                    // The stderr body names the loss: an owner-less
                    // selection ("no owner for the clipboard"), an
                    // inaccessible display, or a target refusal.
                    let stderr = String::from_utf8_lossy(&out.stderr)
                        .trim()
                        .split('\n')
                        .collect::<Vec<&str>>()
                        .join(" | ");
                    log::warn!(
                        "capture rescue read: status={} stdout={}B stderr=({stderr}) DISPLAY={display}",
                        out.status,
                        out.stdout.len()
                    );
                    None
                }
            }
            Err(e) => {
                log::warn!("capture rescue read failed to spawn xclip: {e} DISPLAY={display}");
                None
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn read_text_rescue(&mut self) -> Option<String> {
        None
    }
    fn read_text(&mut self) -> Result<String, String> {
        use tauri_plugin_clipboard_manager::ClipboardExt;
        let read = self.app.clipboard().read_text().map_err(|e| e.to_string());
        #[cfg(target_os = "linux")]
        {
            let fresh = self.read_text_rescue();
            diagnose(&read, &fresh);
        }
        read
    }

    fn read_html(&mut self) -> Option<String> {
        // arboard opens the clipboard per operation (its own docs: it
        // "only truly opens the clipboard during each operation"), so a
        // dedicated handle coexists with the plugin's long-lived one.
        if self.html_board.is_none() {
            self.html_board = arboard::Clipboard::new().ok();
        }
        let board = self.html_board.as_mut()?;
        let html = board.get().html().ok()?;
        let html = html.trim().to_string();
        (!html.is_empty()).then_some(html)
    }

    fn read_image(&mut self) -> Result<RawImage, String> {
        use tauri_plugin_clipboard_manager::ClipboardExt;
        self.app
            .clipboard()
            .read_image()
            .map_err(|e| e.to_string())
            .map(|image| RawImage {
                width: image.width(),
                height: image.height(),
                rgba: image.rgba().to_vec(),
            })
    }

    /// Raw macOS pasteboard image flavors: arboard reads only public.tiff;
    /// GUI launch sessions can come up empty there while the server still
    /// serves public.png or the legacy NeXT TIFF flavor. Returns
    /// (width, height, rgba) decoded from the first readable flavor.
    #[cfg(target_os = "macos")]
    fn read_raw_image(&mut self) -> Option<RawImage> {
        use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeTIFF};
        use objc2_foundation::NSString;
        use std::io::Cursor;

        let pasteboard = NSPasteboard::generalPasteboard();
        for data_type in [
            unsafe { NSPasteboardTypeTIFF },
            unsafe { NSPasteboardTypePNG },
            &NSString::from_str("NeXT TIFF v4.0 pasteboard type"),
        ] {
            let Some(data) = pasteboard.dataForType(data_type) else {
                continue;
            };
            let bytes = data.to_vec();
            let Ok(reader) = image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format()
            else {
                continue;
            };
            let Ok(decoded) = reader.decode() else {
                continue;
            };
            let rgba = decoded.into_rgba8();
            return Some(RawImage {
                width: rgba.width(),
                height: rgba.height(),
                rgba: rgba.into_raw(),
            });
        }
        None
    }

    #[cfg(target_os = "macos")]
    fn gate_image_attempts(&mut self, gate: &mut Option<PasteboardAccess>) -> bool {
        gate_note(gate, pasteboard_access())
    }

    fn source_process(&mut self) -> Option<String> {
        frontmost_process()
    }

    /// The marker check carries on Windows only: the registered
    /// ExcludeClipboardContentFromMonitorProcessing format, the marker our
    /// own concealed dictation writes carry. macOS history-exclusion
    /// markers (org.nspasteboard.ConcealedType) stay at status quo — the
    /// mac-side read lands when the mac dictation legs resume (see #196's
    /// verification notes). Linux has no marker convention on this path
    /// (its plain write is deliberate), so the trait default holds.
    #[cfg(target_os = "windows")]
    fn carries_history_exclude(&mut self) -> bool {
        use std::sync::OnceLock;
        use windows::Win32::System::DataExchange::{
            IsClipboardFormatAvailable, RegisterClipboardFormatA,
        };
        use windows::core::PCSTR;
        static HISTORY_EXCLUDE: OnceLock<u32> = OnceLock::new();
        static NAME: OnceLock<Vec<u8>> = OnceLock::new();
        // The one marker that means "no clipboard manager may record
        // this" (our own dictation writes it, as do password managers).
        // The ANSI literal builds from a null-terminated byte buffer —
        // the same PWSTR-from-buffer shape the rest of this file uses,
        // since the w! macro's string types resolve across two `windows`
        // crate versions in this dependency tree.
        let name = NAME.get_or_init(|| b"ExcludeClipboardContentFromMonitorProcessing\0".to_vec());
        let format = HISTORY_EXCLUDE
            .get_or_init(|| unsafe { RegisterClipboardFormatA(PCSTR(name.as_ptr())) });
        unsafe { IsClipboardFormatAvailable(*format).is_ok() }
    }
}

/// What the caller should do after one poll: the normal cadence sleeps,
/// while the original `continue` paths (self-paste skip, raw-fallback
/// capture, gate denial) re-check immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    Sleep,
    Immediate,
}

/// The clipboard watcher: dedupe ("last" signature tracking), self-paste
/// suppression, privacy-gate handling, and capture. Generic over the
/// clipboard port so the loop is testable without a running app.
pub struct Watcher<C: ClipSource> {
    clip: C,
    /// Signature of the clipboard as of the previous poll: the trimmed
    /// text, or an image's pixel hash.
    last: Option<String>,
    /// macOS pasteboard privacy-gate state; None until the first probe.
    gate: Option<PasteboardAccess>,
    /// Consecutive fully-failing polls (text and image both); the rescue
    /// read fires once this looks persistent (see RESCUE_AFTER_FAILURES).
    consecutive_failures: u32,
}

/// After this many consecutive failing polls, the rescue read runs once
/// per subsequent failure (a success resets the count).
const RESCUE_AFTER_FAILURES: u32 = 3;

impl<C: ClipSource> Watcher<C> {
    pub fn new(clip: C) -> Self {
        Self {
            clip,
            last: None,
            gate: None,
            consecutive_failures: 0,
        }
    }

    /// Probe the pasteboard gate once so its state is visible in the log
    /// before the first capture cycle decides whether to attempt reads.
    pub fn probe_gate(&mut self) {
        let Self { clip, gate, .. } = self;
        let _ = clip.gate_image_attempts(gate);
    }

    /// The clipboard signature of one poll: the trimmed text; an HTML
    /// flavor is appended after a separator so a richer flavor landing on
    /// an unchanged plain text still counts as a change (the plain-text
    /// re-copy path then lets the store's richer-flavor rule upgrade the
    /// existing entry).
    fn signature(text: &str, html: &Option<String>) -> String {
        match html {
            Some(html) => format!("{text}\u{1}{html}"),
            None => text.to_string(),
        }
    }

    /// Poll the clipboard once and capture a changed entry, deduplicating
    /// by content (text by itself, images by their pixel hash). Self-paste
    /// of this app's own clips is skipped for both kinds. Exclusion rules
    /// (password managers, content regexes, do-not-monitor markers) skip
    /// the capture while still recording the clipboard signature, so an
    /// excluded copy dedupes the next read of the same content. `on_capture`
    /// runs once per newly captured clip (the production callback emits
    /// the view).
    pub fn poll_one(
        &mut self,
        state: &AppState,
        rules: &crate::exclusions::ExclusionRules,
        on_capture: &mut dyn FnMut(),
    ) -> Tick {
        let process = self.clip.source_process();
        // The rescue read: on Linux, after consecutive fully-failing
        // polls, a fresh-connection subprocess read bypasses the
        // in-process clipboard backend. Everything downstream (dedupe,
        // rules, self-paste skip) runs on the rescued text exactly as a
        // plugin read.
        let read = match self.clip.read_text() {
            Ok(text) => Ok(text),
            Err(error) => {
                if self.consecutive_failures + 1 >= RESCUE_AFTER_FAILURES
                    && let Some(rescued) = self.clip.read_text_rescue()
                {
                    log::warn!(
                        "clipboard read rescued after {} failing polls ({}); {} bytes via the fresh-connection reader",
                        self.consecutive_failures,
                        error,
                        rescued.len()
                    );
                    Ok(rescued)
                } else {
                    Err(error)
                }
            }
        };
        match read {
            Ok(current) => {
                self.consecutive_failures = 0;
                let text = current.trim().to_string();
                let html = self.clip.read_html();
                // the marker check rides its own poll: a concealed write
                // (our own dictation delivers, or any other manager's)
                // skips capture while the signature still dedupes
                if self.clip.carries_history_exclude() {
                    self.last = Some(Self::signature(&text, &html));
                    log::debug!(
                        "clipboard content carries a history-exclusion marker; not captured ({} bytes)",
                        text.len()
                    );
                    return Tick::Sleep;
                }
                let changed = self.last.as_ref() != Some(&Self::signature(&text, &html));
                if changed {
                    log::debug!("watcher read: {} bytes", text.len());
                    // The exclusion gate covers both flavors: the plain
                    // text, the html markup beside it, and the source
                    // process — an excluded copy carries neither flavor.
                    let excluded_html = html
                        .as_deref()
                        .map(|html| rules.matches(html, process.as_deref()))
                        .unwrap_or(false);
                    if excluded_html || rules.matches(&text, process.as_deref()) {
                        log::info!(
                            "clipboard content excluded by rules (process={:?}, {} bytes)",
                            process,
                            text.len()
                        );
                    } else if !state.is_recent_self_paste(&text)
                        && !text.trim().is_empty()
                        && state.push_item(HistoryItem::rich(text.clone(), html.clone()))
                    {
                        log::info!(
                            "captured clip ({} bytes){}",
                            text.len(),
                            if html.is_some() {
                                " with html flavor"
                            } else {
                                ""
                            }
                        );
                        on_capture();
                    }
                }
                self.last = Some(Self::signature(&text, &html));
                Tick::Sleep
            }
            Err(text_error) => {
                // macOS privacy gate: a denied behavior fails both reads,
                // so the gate decides whether image attempts are worth it.
                let attempt_image = self.clip.gate_image_attempts(&mut self.gate);
                match self.clip.read_image() {
                    Ok(image) => self.image_tick(state, rules, image, on_capture),
                    Err(image_error) => {
                        // arboard looks up a single flavor (public.tiff).
                        // GUI launch sessions can serve images under other
                        // flavors (public.png, legacy NeXT TIFF) while the
                        // arboard lookup comes up empty — fall back to a
                        // raw pasteboard read across all of them.
                        if let Some(image) = self.clip.read_raw_image() {
                            self.image_tick(state, rules, image, on_capture);
                            return Tick::Immediate;
                        }
                        if !attempt_image {
                            log::debug!(
                                "pasteboard reads denied by the macOS privacy gate; watching for the user to grant access"
                            );
                            return Tick::Immediate;
                        }
                        // A rescue that returned data leaves the count
                        // cleared (the Ok arm above never ran); the ones
                        // that keep failing after the rescue count for it.
                        log::error!(
                            "clipboard read failed: text {text_error}; image {image_error}"
                        );
                        self.consecutive_failures += 1;
                        if self.consecutive_failures == RESCUE_AFTER_FAILURES
                            && cfg!(target_os = "linux")
                        {
                            log::info!(
                                "capture reader rescue enabled ({} consecutive failing polls): fresh-connection reads ride the poller",
                                self.consecutive_failures
                            );
                        }
                        Tick::Sleep
                    }
                }
            }
        }
    }

    /// Capture one image read: skip empty pixels and self-pastes, otherwise
    /// hash-address the PNG on disk, push, and log. The raw-flavor fallback
    /// path discards the returned tick (it always re-polls immediately).
    fn image_tick(
        &mut self,
        state: &AppState,
        rules: &crate::exclusions::ExclusionRules,
        image: RawImage,
        on_capture: &mut dyn FnMut(),
    ) -> Tick {
        let RawImage {
            width,
            height,
            rgba,
        } = image;
        let sig = crate::imagestore::image_identity(&rgba);
        self.last = Some(sig.clone());
        if rgba.is_empty() || state.is_recent_self_paste(&sig) {
            return Tick::Immediate;
        }
        if rules.matches_process(self.clip.source_process().as_deref()) {
            log::info!("clipboard image excluded by process rules");
            return Tick::Sleep;
        }
        match state.capture_image(rgba, width, height) {
            Some(item) => {
                if state.push_item(item) {
                    log::info!("captured image ({width}x{height})");
                    on_capture();
                }
            }
            None => log::error!("image capture failed ({width}x{height})"),
        }
        Tick::Sleep
    }
}

/// The production watcher thread: forever, poll every 400 ms against the
/// tauri clipboard, emitting the view on every capture. The compiled
/// exclusion rules are read from the live rules cell, which apply() keeps
/// the image of the live settings — nothing here re-derives them.
pub fn run(app: AppHandle, event_name: &str) {
    log::info!("clipboard watcher online");
    let mut watcher = Watcher::new(TauriClip::new(app.clone()));
    watcher.probe_gate();
    loop {
        let rules_cell = app.state::<crate::settings::RulesCell>();
        let rules = rules_cell.borrow();
        let state = app.state::<AppState>();
        let mut on_capture = || {
            let _ = app.emit(event_name, state.view());
        };
        let tick = watcher.poll_one(&state, &rules, &mut on_capture);
        drop(rules);
        if tick == Tick::Sleep {
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

/// The name of the frontmost/focused process, best-effort per platform:
/// macOS NSWorkspace, Windows GetForegroundWindow, Linux/X11 xprop. None
/// when the platform cannot tell (e.g. bare Wayland).
pub fn frontmost_process() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSWorkspace;
        let app = unsafe { NSWorkspace::sharedWorkspace().frontmostApplication() }?;
        let name = unsafe { app.localizedName() }?;
        Some(name.to_string())
    }
    #[cfg(target_os = "windows")]
    {
        use std::path::Path;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        let hwnd = unsafe { GetForegroundWindow() };
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            return None;
        }
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return None;
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let name = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .ok()
        .map(|()| {
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            Path::new(&path)
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(path)
        });
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
        name
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let active = std::process::Command::new("xprop")
            .args(["-root", "_NET_ACTIVE_WINDOW"])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .and_then(|ref line| parse_active_window_id(line))?;
        let class = std::process::Command::new("xprop")
            .args(["-id", &active, "WM_CLASS"])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .and_then(|ref line| parse_wm_class(line))?;
        Some(class)
    }
}

/// The first 0x... window id from an xprop -root _NET_ACTIVE_WINDOW line
/// (multi-ScreenX lines carry one id per screen).
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn parse_active_window_id(line: &str) -> Option<String> {
    let id = line
        .split_whitespace()
        .find(|token| token.starts_with("0x"))?
        .trim_end_matches(',')
        .to_string();
    // 0x/0x0 means no active window.
    (id != "0x0" && id != "0x").then_some(id)
}

/// The window class (last quoted token) from an xprop WM_CLASS line:
/// `WM_CLASS(STRING) = "kitty", "kitty"`.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn parse_wm_class(line: &str) -> Option<String> {
    line.split('=')
        .nth(1)?
        .split(',')
        .filter_map(|part| {
            let quoted = part.trim().trim_matches('"');
            (!quoted.is_empty()).then(|| quoted.to_string())
        })
        .next_back()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::testutil;
    use crate::state::{AppState, Store};
    use std::collections::VecDeque;

    /// Configurable mock clipboard recording which reads ran.
    struct MockClip {
        texts: VecDeque<Result<String, String>>,
        images: VecDeque<Result<RawImage, String>>,
        html: OptionDeque,
        raw: Option<RawImage>,
        gate_denied: bool,
        conceal: bool,
        process: Option<String>,
        /// The rescue reader's answer per poll (the fresh-connection read
        /// the poller consults once failures look persistent).
        rescues: VecDeque<Option<String>>,
    }

    /// HTML flavors to hand back per poll; None after the queue runs dry
    /// means a plain clipboard.
    type OptionDeque = VecDeque<Option<String>>;

    impl MockClip {
        /// Queue one text per poll; further polls read empty text.
        fn text(reads: Vec<Result<String, String>>) -> Self {
            Self {
                texts: reads.into(),
                images: VecDeque::new(),
                html: VecDeque::new(),
                raw: None,
                gate_denied: false,
                conceal: false,
                process: None,
                rescues: VecDeque::new(),
            }
        }

        /// Mark the write as dressed with the history-exclusion marker.
        #[allow(dead_code)] // read only through carries_history_exclude
        fn conceal(mut self) -> Self {
            self.conceal = true;
            self
        }

        fn with_process(mut self, process: &str) -> Self {
            self.process = Some(process.into());
            self
        }

        fn with_raw(mut self, raw: Option<RawImage>) -> Self {
            self.raw = raw;
            self
        }

        /// Queue the html flavor of the first poll (drained to None
        /// afterwards, like a rich clipboard going plain).
        fn with_html(mut self, html: Option<&str>) -> Self {
            self.html.push_back(html.map(str::to_owned));
            self
        }

        fn deny_gate(mut self) -> Self {
            self.gate_denied = true;
            self
        }

        fn ok_image(rgba: Vec<u8>) -> RawImage {
            RawImage {
                width: 2,
                height: 2,
                rgba,
            }
        }
    }

    impl ClipSource for MockClip {
        fn read_text(&mut self) -> Result<String, String> {
            self.texts.pop_front().unwrap_or_else(|| Ok(String::new()))
        }

        fn read_image(&mut self) -> Result<RawImage, String> {
            self.images
                .pop_front()
                .unwrap_or_else(|| Err("no image on the clipboard".into()))
        }

        fn read_html(&mut self) -> Option<String> {
            self.html.pop_front().flatten()
        }

        fn read_raw_image(&mut self) -> Option<RawImage> {
            self.raw.take()
        }

        fn gate_image_attempts(&mut self, _gate: &mut Option<PasteboardAccess>) -> bool {
            !self.gate_denied
        }

        fn source_process(&mut self) -> Option<String> {
            self.process.clone()
        }

        fn carries_history_exclude(&mut self) -> bool {
            self.conceal
        }

        fn read_text_rescue(&mut self) -> Option<String> {
            self.rescues.pop_front().flatten()
        }
    }

    impl MockClip {
        /// Queue the rescue reader's answers: one per failing poll after
        /// the threshold, None where the subprocess reader finds nothing.
        fn rescue(mut self, reads: Vec<Option<String>>) -> Self {
            for read in reads {
                self.rescues.push_back(read);
            }
            self
        }
    }

    fn state() -> AppState {
        AppState::with_limits(5)
    }

    fn no_rules() -> crate::exclusions::ExclusionRules {
        crate::exclusions::ExclusionRules::none()
    }
    #[test]
    fn rescue_read_revives_capture_after_persistent_failures() {
        // Three failing polls arm the rescue read; the fresh-connection
        // reader's text enters the store exactly like a plugin read, and
        // a success resets the count (later failures re-arm it from zero).
        let state = state();
        let rules = no_rules();
        let mut watcher = Watcher::new(
            MockClip::text(vec![
                Err("not available".into()),
                Err("not available".into()),
                Err("not available".into()),
                Err("not available".into()),
                Err("not available".into()),
            ])
            .rescue(vec![
                // poll 3 is the first poll past the threshold: the first
                // rescue call consumes this entry (None: the subprocess
                // reader finds nothing yet), and poll 4's rescue lands
                None,
                Some("rescued take".into()),
                None,
                None,
            ]),
        );
        let (mut cb, captured) = counter();

        // four polls: three failures arm the rescue, the fourth lands it
        for _p in 1..=4 {
            watcher.poll_one(&state, &rules, &mut cb);
        }
        assert_eq!(
            store_front(&state),
            "rescued take",
            "poll 4's rescue landed"
        );
        assert_eq!(captured.get(), 1, "one rescued capture");
    }

    /// The store's front text (or empty when the store is).
    fn store_front(state: &AppState) -> String {
        let view = state.view();
        match view.items.first() {
            Some(item) => item.content.clone(),
            None => String::new(),
        }
    }

    /// A poll callback that counts every capture, paired with the counter
    /// to assert against (`captured.get()`).
    fn counter() -> (impl FnMut() + 'static, std::rc::Rc<std::cell::Cell<usize>>) {
        let captured = std::rc::Rc::new(std::cell::Cell::new(0));
        let incr = captured.clone();
        (move || incr.set(incr.get() + 1), captured)
    }

    fn rules_with(rules: Vec<crate::settings::ExclusionRule>) -> crate::exclusions::ExclusionRules {
        crate::exclusions::ExclusionRules::compile(&rules)
    }

    #[test]
    fn excluded_content_skips_capture_and_dedupes_next_read() {
        // A 1Password copy under the default rules is never pushed, and
        // re-reading the same content stays excluded (no duplicates).
        let state = state();
        let rules = rules_with(crate::exclusions::default_rules());
        let mut watcher = Watcher::new(
            MockClip::text(vec![Ok("hunter2".into()), Ok("hunter2".into())])
                .with_process("1Password"),
        );
        let (mut cb, captured) = counter();

        watcher.poll_one(&state, &rules, &mut cb);
        watcher.poll_one(&state, &rules, &mut cb);

        assert_eq!(captured.get(), 0);
        assert!(state.view_items_of(Store::History).is_empty());
    }

    #[test]
    fn marker_dressed_writes_skip_capture_regardless_of_the_mark_window() {
        // The poller consults the history-exclusion markers directly: a
        // concealed dictation write sits in the clipboard far past the
        // 1.5 s self-paste mark window, and a marker-carrying read must
        // never land in the history on any poll.
        let state = state();
        let rules = no_rules();
        let mut watcher = Watcher::new(
            MockClip::text(vec![
                Ok("dictated transcript".into()),
                Ok("dictated transcript".into()),
            ])
            .conceal(),
        );
        let (mut cb, captured) = counter();

        watcher.poll_one(&state, &rules, &mut cb);
        watcher.poll_one(&state, &rules, &mut cb);

        assert_eq!(captured.get(), 0);
        assert!(state.view_items_of(Store::History).is_empty());
    }

    #[test]
    fn content_regex_rule_skips_capture_anywhere_process_scoping_applies() {
        let state = state();
        let rules = rules_with(vec![crate::settings::ExclusionRule::scoped(
            "BEGIN [A-Z ]*PRIVATE KEY",
            None,
        )]);
        let mut watcher = Watcher::new(MockClip::text(vec![Ok(
            "-----BEGIN OPENSSH PRIVATE KEY-----".to_string(),
        )]));
        let (mut cb, captured) = counter();
        watcher.poll_one(&state, &rules, &mut cb);
        assert_eq!(captured.get(), 0);
        assert!(state.view_items_of(Store::History).is_empty());

        // A process-scoped rule only fires for that process: the same
        // content captured from another process goes through, while the
        // scoped process's copy is skipped.
        let scoped = rules_with(vec![crate::settings::ExclusionRule::scoped(
            "hunter2",
            Some("SecretServer"),
        )]);
        let captured_from = |process: &str| {
            let mut watcher =
                Watcher::new(MockClip::text(vec![Ok("hunter2".into())]).with_process(process));
            let (mut cb, captured) = counter();
            watcher.poll_one(&AppState::with_limits(5), &scoped, &mut cb);
            captured.get()
        };
        assert_eq!(captured_from("SecretServer"), 0, "scoped process excluded");
        assert_eq!(captured_from("1Password"), 1, "other process captured");
    }

    #[test]
    fn marker_conventions_skip_capture() {
        let state = state();
        let rules = no_rules();
        let mut watcher = Watcher::new(MockClip::text(vec![Ok(
            "Clipboard Viewer Ignore\r\ns3cret".to_string(),
        )]));
        let (mut cb, captured) = counter();
        watcher.poll_one(&state, &rules, &mut cb);
        assert_eq!(captured.get(), 0);

        let mut watcher = Watcher::new(MockClip::text(vec![Ok(
            "topsecret ExcludeClipboardContentFromMonitorProcessing tail".to_string(),
        )]));
        watcher.poll_one(&state, &rules, &mut cb);
        assert_eq!(captured.get(), 0);
        assert!(state.view_items_of(Store::History).is_empty());
    }

    #[test]
    fn excluded_process_skips_image_capture() {
        let dir = testutil::temp_dir("exclimg");
        let state = state();
        state.open(crate::state::testutil::images(&dir));
        let rules = rules_with(crate::exclusions::default_rules());
        let mut watcher =
            Watcher::new(MockClip::text(vec![Err("image only".into())]).with_process("KeePassXC"));
        watcher
            .clip
            .images
            .push_back(Ok(MockClip::ok_image(testutil::fake_rgba())));
        let (mut cb, captured) = counter();
        let _tick = watcher.poll_one(&state, &rules, &mut cb);
        assert_eq!(captured.get(), 0, "image from an excluded process skipped");
        assert!(state.view_items_of(Store::History).is_empty());
        testutil::clean(&dir);
    }

    #[test]
    fn repeated_text_dedupes_to_one_entry() {
        let state = state();
        let mut watcher = Watcher::new(MockClip::text(vec![
            Ok("a".into()),
            Ok("a".into()),
            Ok("b".into()),
        ]));
        let (mut cb, captured) = counter();

        watcher.poll_one(&state, &no_rules(), &mut cb);
        watcher.poll_one(&state, &no_rules(), &mut cb);
        watcher.poll_one(&state, &no_rules(), &mut cb);

        let items = state.view_items_of(Store::History);
        let contents: Vec<&str> = items.iter().map(|i| i.content.as_str()).collect();
        assert_eq!(contents, vec!["b", "a"], "repeated text captured once");
        assert_eq!(captured.get(), 2);
    }

    #[test]
    fn html_flavor_is_captured_alongside_the_plain_text() {
        let state = state();
        let mut watcher =
            Watcher::new(MockClip::text(vec![Ok("a".into())]).with_html(Some("<b>a</b>")));
        let (mut cb, captured) = counter();
        watcher.poll_one(&state, &no_rules(), &mut cb);

        let items = state.view_items_of(Store::History);
        assert_eq!(captured.get(), 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "a");
        assert_eq!(
            items[0].html.as_deref(),
            Some("<b>a</b>"),
            "rich flavor kept"
        );
    }

    #[test]
    fn html_bearing_recapture_replaces_the_plain_entry_instead_of_duplicating() {
        let state = state();
        // First capture plain (e.g. from a terminal), then the same plain
        // text copied again with an html flavor present (e.g. a browser).
        let mut watcher = Watcher::new(
            MockClip::text(vec![Ok("a".into()), Ok("a".into())])
                .with_html(None)
                .with_html(Some("<b>a</b>")),
        );
        let (mut cb, captured) = counter();
        watcher.poll_one(&state, &no_rules(), &mut cb);
        watcher.poll_one(&state, &no_rules(), &mut || {
            captured.set(captured.get() + 1)
        });

        let items = state.view_items_of(Store::History);
        assert_eq!(items.len(), 1, "richer flavor upgraded, not duplicated");
        assert_eq!(items[0].content, "a");
        assert_eq!(items[0].html.as_deref(), Some("<b>a</b>"));
        assert_eq!(captured.get(), 2);
    }

    #[test]
    fn plain_recapture_keeps_the_rich_flavor_of_the_entry() {
        let state = state();
        let mut watcher = Watcher::new(
            MockClip::text(vec![Ok("a".into()), Ok("a".into())])
                .with_html(Some("<b>a</b>"))
                .with_html(None),
        );
        let (mut cb, captured) = counter();
        watcher.poll_one(&state, &no_rules(), &mut cb);
        watcher.poll_one(&state, &no_rules(), &mut || {
            captured.set(captured.get() + 1)
        });

        let items = state.view_items_of(Store::History);
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].html.as_deref(),
            Some("<b>a</b>"),
            "rich flavor survives"
        );
        assert_eq!(
            captured.get(),
            1,
            "plain re-copy of the richest entry is a no-op"
        );
    }

    #[test]
    fn html_only_change_on_the_same_text_is_seen_as_a_change() {
        // The signature carries the html flavor: a richer flavor landing
        // while the plain text never changes still reaches the store.
        let state = state();
        let mut watcher = Watcher::new(
            MockClip::text(vec![Ok("a".into()), Ok("a".into())])
                .with_html(None)
                .with_html(Some("<b>a</b>")),
        );
        let (mut cb, captured) = counter();
        watcher.poll_one(&state, &no_rules(), &mut cb);
        watcher.poll_one(&state, &no_rules(), &mut || {
            captured.set(captured.get() + 1)
        });

        assert_eq!(captured.get(), 2, "html landing captured");
        let items = state.view_items_of(Store::History);
        assert_eq!(items.len(), 1);
        assert!(items[0].html.is_some());
    }

    #[test]
    fn image_capture_path_is_unchanged_by_html_reads() {
        let dir = testutil::temp_dir("html");
        let state = state();
        state.open(crate::state::testutil::images(&dir));
        let mut watcher =
            Watcher::new(MockClip::text(vec![Err("image only".into())]).with_raw(None));
        watcher
            .clip
            .images
            .push_back(Ok(MockClip::ok_image(crate::state::testutil::fake_rgba())));

        let (mut cb, captured) = counter();
        let tick = watcher.poll_one(&state, &no_rules(), &mut cb);

        assert_eq!(tick, Tick::Sleep);
        assert_eq!(captured.get(), 1);
        assert_eq!(state.view_items_of(Store::History).len(), 1);
        testutil::clean(&dir);
    }

    #[test]
    fn self_paste_suppression_wins_over_capture() {
        // "a" is a clip this app just pasted; the store itself holds only
        // "b", so the store-side dedupe would happily take "a".
        let state = state();
        state.push_history("b".into());
        state.mark_self_paste("a");
        let mut watcher = Watcher::new(MockClip::text(vec![Ok("a".into())]));

        let (mut cb, captured) = counter();
        let tick = watcher.poll_one(&state, &no_rules(), &mut cb);

        let items = state.view_items_of(Store::History);
        let contents: Vec<&str> = items.iter().map(|i| i.content.as_str()).collect();
        assert_eq!(contents, vec!["b"], "self-paste never captured");
        assert_eq!(captured.get(), 0);
        assert_eq!(tick, Tick::Sleep);
    }

    #[test]
    fn gate_denied_path_re_polls_immediately_without_an_error_tick() {
        // Text read fails (e.g. an image-only clipboard under a denied
        // gate); the plugin image read fails too and no raw flavors are
        // readable. The gate denial suppresses the error tick and the
        // watcher keeps polling without capturing.
        let state = state();
        let mut watcher = Watcher::new(MockClip::text(vec![Err("gated".into())]).deny_gate());
        let (mut cb, captured) = counter();

        let tick = watcher.poll_one(&state, &no_rules(), &mut cb);

        assert_eq!(tick, Tick::Immediate, "denied gate re-polls immediately");
        assert_eq!(captured.get(), 0);
        assert!(state.view_items_of(Store::History).is_empty());

        // With the gate granted the same failed reads log the error and
        // return to the normal sleep cadence.
        let mut watcher = Watcher::new(MockClip::text(vec![Err("text".into())]));
        let tick = watcher.poll_one(&state, &no_rules(), &mut cb);
        assert_eq!(tick, Tick::Sleep);
    }

    #[test]
    fn image_capture_then_push_writes_the_png_into_history() {
        let dir = testutil::temp_dir("imghist");
        let state = state();
        state.open(crate::state::testutil::images(&dir));
        let mut watcher =
            Watcher::new(MockClip::text(vec![Err("image only".into())]).with_raw(None));
        watcher
            .clip
            .images
            .push_back(Ok(MockClip::ok_image(testutil::fake_rgba())));

        let (mut cb, captured) = counter();
        let tick = watcher.poll_one(&state, &no_rules(), &mut cb);

        assert_eq!(tick, Tick::Sleep, "captured image returns to sleep cadence");
        assert_eq!(captured.get(), 1, "view emitted on capture");
        let items = state.view_items_of(Store::History);
        assert_eq!(items.len(), 1);
        let path = match &items[0].kind {
            crate::state::ItemKind::Image {
                file,
                width,
                height,
            } => {
                assert_eq!((*width, *height), (2, 2));
                dir.join(file)
            }
            other => panic!("expected image kind, got {other:?}"),
        };
        assert!(path.exists(), "png written to disk by capture");

        testutil::clean(&dir);
    }

    #[test]
    fn empty_or_self_pasted_image_polls_immediately_without_capture() {
        let state = state();
        let mut watcher = Watcher::new(MockClip::text(vec![Err("image only".into())]));
        watcher
            .clip
            .images
            .push_back(Ok(MockClip::ok_image(Vec::new())));

        let (mut cb, captured) = counter();
        let tick = watcher.poll_one(&state, &no_rules(), &mut cb);
        assert_eq!(tick, Tick::Immediate, "empty pixels re-poll immediately");
        assert_eq!(captured.get(), 0);
        assert!(state.view_items_of(Store::History).is_empty());
    }

    #[test]
    fn pasteboard_privacy_behaviors_map_to_gate_states() {
        // NSPasteboardAccessBehavior: 0 default, 1 ask, 2 always allow, 3 always deny.
        assert_eq!(
            pasteboard_access_from_behavior(2),
            PasteboardAccess::Granted
        );
        assert_eq!(pasteboard_access_from_behavior(3), PasteboardAccess::Denied);
        // Default acts as ask on the general pasteboard; ask is ask.
        assert_eq!(pasteboard_access_from_behavior(0), PasteboardAccess::Ask);
        assert_eq!(pasteboard_access_from_behavior(1), PasteboardAccess::Ask);
    }

    #[test]
    fn gate_note_logs_each_transition_once_and_blocks_denied_attempts() {
        let mut gate: Option<PasteboardAccess> = None;
        // First probe reports and logs.
        assert!(gate_note(&mut gate, PasteboardAccess::Granted));
        // Same state: no transition, still allowed.
        assert!(gate_note(&mut gate, PasteboardAccess::Granted));
        // A deny transition is reported once and blocks read attempts.
        assert!(!gate_note(&mut gate, PasteboardAccess::Denied));
        assert!(!gate_note(&mut gate, PasteboardAccess::Denied));
        // Access re-granted resumes capture.
        assert!(gate_note(&mut gate, PasteboardAccess::Granted));
    }

    /// Linux/X11 xprop parsing for the frontmost-process probe.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[test]
    fn xprop_parsing_extracts_the_frontmost_window_class() {
        assert_eq!(
            parse_active_window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x3c00007"),
            Some("0x3c00007".to_string())
        );
        assert_eq!(
            parse_active_window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x3c00007, 0x2a00004"),
            Some("0x3c00007".to_string())
        );
        assert_eq!(
            parse_active_window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x0"),
            None,
            "no active window (0x0) is not an id"
        );
        assert_eq!(
            parse_wm_class("WM_CLASS(STRING) = \"kitty\", \"kitty\""),
            Some("kitty".to_string())
        );
        assert_eq!(
            parse_wm_class("WM_CLASS(STRING) = \"PasswordDlg\", \"1Password\""),
            Some("1Password".to_string())
        );
        assert_eq!(parse_wm_class("no value"), None);
    }
}
