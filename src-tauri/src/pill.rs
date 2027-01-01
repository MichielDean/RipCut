//! The dictation pill window (ticket #197): a frameless, always-on-top,
//! non-focusable overlay that exists only while a take is live (decision:
//! "only during takes" — idle is the first beat before the recording
//! render lands). The clipboard bezel is untouched; this is its own state
//! machine and window (decision #186).
//!
//! Click-through: everything outside the pill's body is click-through
//! (hard requirement). Because OS-level ignoring swallows webview mouse
//! events too, this module owns the toggle with a light poll while the
//! pill is visible: cursor inside the pill's body → interactive, cursor
//! outside → click-through. On Wayland the input-region toggle is best
//! effort; when the platform refuses, the pill stays fully interactive
//! (a pill that traps clicks is worse than one that never blocks) and the
//! on-pill stop remains the dependable cancel (decision #185).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder, Wry};

pub const PILL_LABEL: &str = "pill";

/// Fixed footprint in logical pixels, the full waveform pill from the
/// first frame of a take (no window resizes mid-take: a resize forces a
/// position recompute that has mis-anchored the pill across monitors).
/// The pill body is rendered inset by PADDING_PX so the frame
/// edges stay click-through; the frontend draws with the same constant.
pub const PILL_FULL_WIDTH: f64 = 208.0;
pub const PILL_HEIGHT: f64 = 64.0;
/// The default pill_placement value, shared by settings defaults, the
/// validation fallback, and the settings-state fallback so the copies
/// cannot drift.
pub const PILL_PLACEMENT_DEFAULT: &str = "bottom-center";
/// Interactive-body inset from the window frame, logical pixels. Keep
/// both (Rust + `src/Pill.tsx`) on this one value: on macOS the body is
/// invisible padding around the drawn pill; on Windows/Linux (opaque
/// windows) it is the visible frame ring that reads as the pill's
/// outline, so it stays lean (6px); Windows clips the window to the
/// capsule region so the ring follows the pill's shape.
pub const PADDING_PX: i32 = 6;

/// How often the click-through poll re-evaluates the cursor: fast enough
/// that a hover on the pill feels instant. The pill lives only during
/// takes, so the loop idles whenever the window is hidden.
const POLL_INTERVAL: Duration = Duration::from_millis(30);

/// Monitor-independent screen geometry for the unit tests: one monitor's
/// frame in physical pixels plus its name.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorRect {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl MonitorRect {
    fn contains(&self, cx: i32, cy: i32) -> bool {
        cx >= self.x && cx < self.x + self.width && cy >= self.y && cy < self.y + self.height
    }
}

/// Which monitor a cursor is on: the first containing frame.
fn monitor_for(monitors: &[MonitorRect], cx: i32, cy: i32) -> Option<usize> {
    monitors.iter().position(|m| m.contains(cx, cy))
}

/// The pill's configurable spots (pill_placement): bottom-center is the
/// default — the take's HUD sits where the eyes already are; the middle
/// and corners are the classic HUD docks. Dragging only moves the pill
/// for the current take; every take anchors at the placement.
fn anchor_center(m: &MonitorRect, pill_w: i32, pill_h: i32) -> (i32, i32) {
    (m.x + (m.width - pill_w) / 2, m.y + (m.height - pill_h) / 2)
}

fn anchor_top_center(m: &MonitorRect, pill_w: i32, _pill_h: i32) -> (i32, i32) {
    (m.x + (m.width - pill_w) / 2, m.y + 24)
}

fn anchor_bottom_left(m: &MonitorRect, _pill_w: i32, pill_h: i32) -> (i32, i32) {
    (m.x + 24, m.y + m.height - pill_h - 24)
}

fn anchor_bottom_center(m: &MonitorRect, pill_w: i32, pill_h: i32) -> (i32, i32) {
    (m.x + (m.width - pill_w) / 2, m.y + m.height - pill_h - 24)
}

fn anchor_bottom_right(m: &MonitorRect, pill_w: i32, pill_h: i32) -> (i32, i32) {
    (m.x + m.width - pill_w - 24, m.y + m.height - pill_h - 24)
}

/// The default anchor for a placement value; an unknown value falls to
/// the bottom-center (the settings validation should make that
/// unreachable).
fn anchor_for(placement: &str, m: &MonitorRect, pill_w: i32, pill_h: i32) -> (i32, i32) {
    match placement {
        "center" => anchor_center(m, pill_w, pill_h),
        "top-center" => anchor_top_center(m, pill_w, pill_h),
        "bottom-left" => anchor_bottom_left(m, pill_w, pill_h),
        "bottom-right" => anchor_bottom_right(m, pill_w, pill_h),
        _ => anchor_bottom_center(m, pill_w, pill_h),
    }
}

/// Creates the pill webview (hidden). Built in Rust rather than tauri.conf
/// on purpose: the platform-specific macOS config replaces the whole
/// `app.windows` array, so a config-side window would silently lose its
/// mac entry (or force a duplication the next editor would reintroduce).
pub fn create(app: &AppHandle<Wry>) {
    // WebView2 (Windows) and WebKitGTK without a compositor (the common
    // X11 desktop) render transparent windows black — the same fact the
    // main bezel carries (macOS-only transparency). The pill matches:
    // transparent on macOS, opaque body everywhere else.
    #[cfg(target_os = "macos")]
    let builder =
        WebviewWindowBuilder::new(app, PILL_LABEL, WebviewUrl::default()).transparent(true);
    #[cfg(not(target_os = "macos"))]
    let builder = WebviewWindowBuilder::new(app, PILL_LABEL, WebviewUrl::default());
    // Windows builds the pill hidden: a visible-then-hide build maps the
    // window for a frame before the hide lands, flashing a small empty
    // window at every app launch. Show/hidden state still behaves: the
    // settings window has always been a hidden-built window that later
    // shows fine on Windows. Linux keeps the visible-then-hide build: a
    // hidden-built window never maps when later shown there (GTK quirk).
    #[cfg(target_os = "windows")]
    let builder = builder.visible(false);
    let window = match builder
        .title("RipCut Dictation")
        .decorations(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        // macOS/Linux create visible and hide before the event loop runs
        // (a hidden-built window never maps when later shown there, the
        // GTK quirk `configure_windows` and shots.rs dodge too); Windows
        // builds hidden so the launch never maps the pill at all, and
        // `show_for_take` behaves either way.
        .shadow(false)
        .inner_size(PILL_FULL_WIDTH, PILL_HEIGHT)
        .focusable(false)
        .build()
    {
        Ok(window) => window,
        Err(e) => {
            log::error!("pill window build failed: {e}");
            return;
        }
    };
    if let Err(e) = window.hide() {
        log::error!("pill initial hide failed: {e}");
    }
    // Windows-only rounding: DWM draws the corner preference over the
    // opaque window's square corners, and the capsule window region clips
    // the whole window to the pill's shape, so the 6px frame ring reads
    // as the pill's outline rather than a rounded rectangle.
    // tauri's HWND comes from its own windows-crate version, so the
    // pointer crosses to ours by construction.
    #[cfg(target_os = "windows")]
    if let Ok(raw) = window.hwnd() {
        if let Err(e) = unsafe {
            windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                windows::Win32::Foundation::HWND(raw.0 as *mut core::ffi::c_void),
                windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE,
                &windows::Win32::Graphics::Dwm::DWMWCP_ROUND as *const _
                    as *const core::ffi::c_void,
                core::mem::size_of::<windows::Win32::Graphics::Dwm::DWM_WINDOW_CORNER_PREFERENCE>()
                    as u32,
            )
        } {
            log::warn!("pill dwm corner preference failed: {e}");
        }

        // The window region: a true capsule (semicircular ends), not the
        // ~8px DWM system radius — the 6px frame ring then reads as the
        // pill's outline, not a rounded rectangle. `clip_capsule` is
        // re-applied on every show: a creation-time clip carries the
        // primary monitor's DPI and mis-clips on other-DPI monitors.
        clip_capsule(&window);
    }
    // The removed drag memory leaves stale geometry files on every
    // install that ever dragged the pill: sweep it once here — idempotent,
    // cheap, and gone for good after this build runs once.
    let stale = app
        .path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("pill-geometry.json"));
    if let Some(stale) = stale {
        match std::fs::remove_file(&stale) {
            Ok(()) => log::info!("stale pill geometry removed: {}", stale.display()),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                log::warn!("stale pill geometry sweep failed: {e}")
            }
            Err(_) => {}
        }
    }
    // Click-through starts in the poll below — and only while the window
    // is mapped. Calling set_ignore_cursor_events on an unrealized
    // (hidden) window panics tao's event loop (an input-shape request on
    // a None gtk handle), so the poll issues toggles for a visible
    // window only.
    spawn_click_through_poll(app.clone());
}

/// Windows-only: clip the pill window to a capsule sized to its current
/// physical pixels. The region is physical, so a window that has landed
/// on a different-DPI monitor (Windows rescales its physical size) must
/// re-clip here or a stale region cuts the pill partway transparent —
/// this runs at creation and again on every show.
#[cfg(target_os = "windows")]
fn clip_capsule(window: &tauri::WebviewWindow<Wry>) {
    let Ok(raw) = window.hwnd() else {
        log::warn!("pill capsule clip skipped: no hwnd yet");
        return;
    };
    // Prefer the window's actual physical size over the logical x
    // scale-factor math: the outer size already carries whichever
    // monitor's DPI the window currently sits on, and the scale factor
    // can lag the move by a refresh. A pre-map window reports zeros —
    // fall back to the logical footprint.
    let (w, h) = match window.outer_size() {
        Ok(size) if size.width > 0 && size.height > 0 => (size.width as i32, size.height as i32),
        _ => {
            let scale = window.scale_factor().unwrap_or(1.0);
            ((PILL_FULL_WIDTH * scale) as i32, (PILL_HEIGHT * scale) as i32)
        }
    };
    // CreateRoundRectRgn returns an owned HRGN (null when it fails);
    // SetWindowRgn takes ownership of the region — no delete needed.
    let rgn = unsafe { windows::Win32::Graphics::Gdi::CreateRoundRectRgn(0, 0, w + 1, h + 1, h, h) };
    if rgn.0.is_null() {
        log::warn!("pill capsule region creation failed");
    } else if unsafe {
        windows::Win32::Graphics::Gdi::SetWindowRgn(
            windows::Win32::Foundation::HWND(raw.0 as *mut core::ffi::c_void),
            Some(rgn),
            true,
        )
    } == 0
    {
        log::warn!("pill window region failed");
    }
}

/// Places the pill for a take and shows it, anchored at the placement
/// setting on the cursor's monitor. Dragging moves the pill for the
/// running take only; every take anchors fresh (user stories 7/8:
/// cursor's monitor).
pub fn show_for_take(app: &AppHandle<Wry>) {
    let Some(window) = app.get_webview_window(PILL_LABEL) else {
        crate::diag::app_log(app, "pill: no pill window handle at take start");
        return;
    };
    // All main-loop-blocking getters (cursor, sizes, monitors) resolve
    // BEFORE the lifecycle lock: the lock holder must never wait on the
    // event loop, or a dismissal running there waits for the holder in a
    // lock-order inversion that freezes the loop for good.
    let cursor = match app.cursor_position() {
        Ok(p) => p,
        Err(e) => {
            log::warn!("pill: cursor position unavailable, showing in place: {e}");
            set_position_and_show(&window, None);
            return;
        }
    };
    let (cx, cy) = (cursor.x as i32, cursor.y as i32);
    let pill_size = window.outer_size().unwrap_or_default();
    let pill_w = (pill_size.width as i32).max(1);
    let pill_h = (pill_size.height as i32).max(1);
    // Size self-heal is gone with the mid-take resizes: a WWM/DPI change
    // that resized the pill desyncs the PADDING_PX-based click-through
    // regions for the whole process. Log loudly so the drift is
    // observable instead of silent.
    {
        let scale = window.scale_factor().unwrap_or(1.0);
        let expect_w = (PILL_FULL_WIDTH * scale).round() as u32;
        let expect_h = (PILL_HEIGHT * scale).round() as u32;
        if pill_size.width != expect_w || pill_size.height != expect_h {
            log::warn!(
                "pill window size drifted: {}x{}, expected {expect_w}x{expect_h} — click-through regions may be off",
                pill_size.width,
                pill_size.height
            );
        }
    }
    let monitors: Vec<MonitorRect> = app
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .map(|m| MonitorRect {
            name: m.name().map_or_else(String::new, |v| v.clone()),
            x: m.position().x,
            y: m.position().y,
            width: m.size().width as i32,
            height: m.size().height as i32,
        })
        .collect();
    let target = monitor_for(&monitors, cx, cy).and_then(|idx| monitors.get(idx).cloned());
    let placement = target.map(|monitor| {
        anchor_for(
            &app.try_state::<crate::settings::SettingsCell>()
                .map(|cell| cell.with(|s| s.pill_placement.clone()))
                .unwrap_or_else(|| PILL_PLACEMENT_DEFAULT.to_string()),
            &monitor,
            pill_w,
            pill_h,
        )
    });
    // The show and every stale dismissal serialize (lock held only for
    // the epoch bump and the fire-and-forget dispatches): a dismissal's
    // check+hide on the main loop can never land between the bump and
    // the visible pill.
    let _guard = crate::sync::lock(&PILL_LIFECYCLE);
    DISMISS_EPOCH.fetch_add(1, Ordering::Relaxed);
    match placement {
        Some((x, y)) => set_position_and_show(&window, Some((x, y))),
        None => set_position_and_show(&window, None),
    }
}

fn set_position_and_show(window: &tauri::WebviewWindow<Wry>, pos: Option<(i32, i32)>) {
    // Place before the show and again after it: the pre-show move is the
    // honored spot whenever the window manager respects client positions,
    // and the post-show move corrects compositors that preempt a move
    // with their own initial-placement pass (observed on X11+openbox).
    // One frame at a stale spot is imperceptible on a frameless
    // always-on-top window.
    if let Some((x, y)) = pos
        && let Err(e) = window.set_position(PhysicalPosition::new(x, y))
    {
        log::warn!("pill pre-show place failed: {e}");
    }
    // The pre-show move landed the window on the target monitor. A
    // cross-DPI move rescales the window's physical size while the
    // webview can keep the old scale — the body then paints smaller than
    // the window and the remainder shows the window edge. Re-assert the
    // logical footprint (a no-op when the size is already right) so the
    // window, the webview and the capsule clip all agree on one size.
    if let Err(e) = window.set_size(LogicalSize::new(PILL_FULL_WIDTH, PILL_HEIGHT)) {
        log::warn!("pill pre-show resize failed: {e}");
    }
    // With window and webview at the target monitor's DPI, re-clip: a
    // creation-time region carries the primary monitor's DPI.
    #[cfg(target_os = "windows")]
    clip_capsule(window);
    if let Err(e) = window.show() {
        // A show refusal is a real degradation: log it loudly once and
        // keep going (the app's own surfaces stay functional).
        log::error!("pill show failed: {e}");
    }
    if let Some((x, y)) = pos
        && let Err(e) = window.set_position(PhysicalPosition::new(x, y))
    {
        log::warn!("pill place failed: {e}");
    }
}

/// Bumped on every `show_for_take`: a dismissal scheduled before the bump
/// no longer fires on top of a newer, possibly live take (rapid
/// re-dictation is the normal flow). Every show and every dismissal's
/// check+hide pair serialize through PILL_LIFECYCLE, so a just-started
/// take can never be hidden by a stale dismissal.
static DISMISS_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PILL_LIFECYCLE: Mutex<()> = Mutex::new(());

/// Hides the pill once, from whichever callback gets there first — unless
/// a newer take started first (the epoch moved) or one is live right now.
/// The decision runs on the main loop inside the lifecycle lock, the same
/// lock `show_for_take` holds, so the check and the hide observe the
/// state one show sees.
fn hide_soon(app: &AppHandle<Wry>, delay: Duration) {
    let app = app.clone();
    let epoch = DISMISS_EPOCH.load(Ordering::Relaxed);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        let task_app = app.clone();
        let _ = app.run_on_main_thread(move || {
            let _guard = crate::sync::lock(&PILL_LIFECYCLE);
            if epoch != DISMISS_EPOCH.load(Ordering::Relaxed) {
                return; // a newer take owns the pill
            }
            if task_app
                .try_state::<crate::dictation::DictationState>()
                .map(|s| s.is_recording())
                .unwrap_or(false)
            {
                return; // a take went live in the window
            }
            if let Some(window) = task_app.get_webview_window(PILL_LABEL) {
                let _ = window.hide();
            }
        });
    });
}

/// Schedules the hide for a dictation stage, if one applies — the
/// window's footprint never changes, so this only decides timing. The
/// dismissal windows are the stage enum's own; the live stages carry no
/// dismissal (the take itself is the lifetime), so only terminal ones
/// hide here.
pub fn dismiss_on_stage(app: &AppHandle<Wry>, stage: crate::dictation::stage::TakeStage) {
    if let Some(delay) = stage.dismissal() {
        hide_soon(app, delay);
    }
}

/// The terminal states (error, stopping, transcribing) have no live take
/// to cancel — their dismiss gesture hides the pill itself; an upload
/// already in flight finishes or fails on its own path. The lifecycle
/// lock and the live-take recheck are the server-side guard behind a
/// possibly stale frontend stage.
#[tauri::command]
pub fn dismiss_pill(app: AppHandle<Wry>) {
    let _guard = crate::sync::lock(&PILL_LIFECYCLE);
    // stale dismissal timers become no-ops on top of a hidden pill
    DISMISS_EPOCH.fetch_add(1, Ordering::Relaxed);
    if app
        .try_state::<crate::dictation::DictationState>()
        .map(|s| s.is_recording())
        .unwrap_or(false)
    {
        return; // a live take owns the pill; the stale click must not hide it
    }
    if let Some(window) = app.get_webview_window(PILL_LABEL) {
        let _ = window.hide();
    }
}

/// The pill's log seam for frontend gestures: one line per gesture the
/// webview dispatches (clicks, drags), so the e2e drivers can tell "the
/// webview got the click" from "the click never crossed the OS layer".
#[tauri::command]
pub fn pill_log(app: AppHandle, message: String) {
    crate::diag::app_log(&app, &message);
}

/// The click-through poll: while the pill is visible, the cursor is either
/// over the pill's body (interactive) or not (click-through). The pill
/// body is the window frame inset by PADDING_PX logical pixels on each
/// side — same constant the frontend lays out with.
fn spawn_click_through_poll(app: AppHandle<Wry>) {
    // A spawn failure leaves the pill in its created state (interactive):
    // never blocking, never invisible-friendly — but the next take still
    // works; the pill only ever sits over its own body during takes.
    let spawn = std::thread::Builder::new()
        .name("pill-clickthrough".into())
        .spawn(move || {
            // The window's physical start is interactive (macOS/Linux
            // create visible, hidden pre-loop; Windows builds hidden —
            // the initial state is interactive either way); tracking
            // starts there so the first tick after a show applies the
            // real state — including flipping to click-through when the
            // cursor never came near the body.
            // Arc atomics: the applied state changes on the main loop
            // (inside the toggle closure), the tick reads it here.
            let ignored = Arc::new(AtomicBool::new(false));
            let consecutive_failures = Arc::new(AtomicU64::new(0));
            // Re-apply the input mode after every show: an X11 shape can
            // be dropped by a WM reparent without the cached state
            // noticing, so the first visible tick forces one application.
            let need_resync = AtomicBool::new(true);
            loop {
                std::thread::sleep(POLL_INTERVAL);
                let Some(window) = app.get_webview_window(PILL_LABEL) else {
                    continue;
                };
                // Toggle calls run only while the window is mapped: an
                // input-shape request on an unrealized (hidden) window
                // panics tao's GTK event loop. Hidden pill = no cursor to
                // block; the state re-syncs on the first tick of a show.
                let visible = window.is_visible().unwrap_or(false);
                if !visible {
                    need_resync.store(true, Ordering::Relaxed);
                    continue;
                }
                let want_ignored = {
                    match (app.cursor_position(), window.outer_position()) {
                        (Ok(cursor), Ok(origin)) => {
                            let size = match window.outer_size() {
                                Ok(size) => size,
                                Err(e) => {
                                    log::warn!("pill outer size unavailable: {e}");
                                    continue;
                                }
                            };
                            let scale = window.scale_factor().unwrap_or(1.0);
                            let pad = (PADDING_PX as f64 * scale).round() as i32;
                            let cx = cursor.x as i32;
                            let cy = cursor.y as i32;
                            let bx = origin.x + pad;
                            let by = origin.y + pad;
                            let bw = (size.width as i32).max(0) - 2 * pad;
                            let bh = (size.height as i32).max(0) - 2 * pad;
                            let inside = cx >= bx && cx < bx + bw && cy >= by && cy < by + bh;
                            !inside
                        }
                        // Unresolvable facts never trap the cursor:
                        // interactive.
                        (Err(_), _) | (_, Err(_)) => false,
                    }
                };
                let resync = need_resync.swap(false, Ordering::Relaxed);
                if want_ignored == ignored.load(Ordering::Relaxed) && !resync {
                    continue;
                }
                // The toggle dispatches onto the main loop next to the
                // hide/show requests: the closure's own is_visible check
                // and the input-shape call observe the loop's window
                // state, so a hide that raced this tick turns the toggle
                // into a no-op instead of an input-shape on an
                // unrealized window (which panics tao's GTK event loop).
                let toggle_app = app.clone();
                let toggle_ignored = want_ignored;
                let ignored_state = Arc::clone(&ignored);
                let failure_count = Arc::clone(&consecutive_failures);
                let _ = app.run_on_main_thread(move || {
                    let Some(window) = toggle_app.get_webview_window(PILL_LABEL) else {
                        return;
                    };
                    if !window.is_visible().unwrap_or(false) {
                        return; // hidden under us: the next tick re-syncs
                    }
                    match window.set_ignore_cursor_events(toggle_ignored) {
                        Ok(()) => {
                            ignored_state.store(toggle_ignored, Ordering::Relaxed);
                            failure_count.store(0, Ordering::Relaxed);
                            // one line per applied transition: the receipt
                            // chain's ground truth for the driver's click
                            // legs (click-through on/off)
                            crate::diag::app_log(
                                &toggle_app,
                                &format!("pill input mode: ignored={toggle_ignored}"),
                            );
                        }
                        // Wayland and uncooperative compositors: retry
                        // quietly on later ticks (a transient hiccup must
                        // not disable the toggle for every future take).
                        Err(e) => {
                            let n = failure_count.fetch_add(1, Ordering::Relaxed) + 1;
                            if n == 1 || n.is_multiple_of(64) {
                                log::warn!("pill click-through toggle unavailable (x{n}): {e}");
                            }
                        }
                    }
                });
            }
        });
    if let Err(e) = spawn {
        log::warn!("pill click-through poll failed to start: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PILL: (i32, i32) = (PILL_FULL_WIDTH as i32, PILL_HEIGHT as i32);

    fn monitor(x: i32, y: i32, w: i32, h: i32, name: &str) -> MonitorRect {
        MonitorRect {
            name: name.to_string(),
            x,
            y,
            width: w,
            height: h,
        }
    }

    #[test]
    fn monitor_for_finds_containing_frame() {
        let left = monitor(0, 0, 1920, 1080, "left");
        let right = monitor(1920, 0, 1920, 1080, "right");
        let all = vec![left, right];
        assert_eq!(monitor_for(&all, 100, 100), Some(0));
        assert_eq!(
            monitor_for(&all, 1990, 500),
            Some(1),
            "cursor on second monitor"
        );
        assert_eq!(monitor_for(&all, 5000, 500), None, "cursor off-screen");
    }

    #[test]
    fn anchor_for_branches_on_the_placement() {
        let m = monitor(0, 0, 1920, 1080, "main");
        // top-center: centered x, the safety margin from the top
        let (x, y) = anchor_for("top-center", &m, PILL.0, PILL.1);
        assert_eq!(x, (1920 - 208) / 2);
        assert_eq!(y, 24);
        // bottom-center (the default): centered x, off the bottom edge
        let (x, y) = anchor_for("bottom-center", &m, PILL.0, PILL.1);
        assert_eq!(x, (1920 - 208) / 2);
        assert_eq!(y, 1080 - 64 - 24);
        // bottom-left: the left corner dock, off the edges
        let (x, y) = anchor_for("bottom-left", &m, PILL.0, PILL.1);
        assert_eq!(x, 24);
        assert_eq!(y, 1080 - 64 - 24);
        // bottom-right: the classic corner dock, off the edges
        let (x, y) = anchor_for("bottom-right", &m, PILL.0, PILL.1);
        assert_eq!(x, 1920 - 208 - 24);
        assert_eq!(y, 1080 - 64 - 24);
        // unknown values fall to the bottom-center
        assert_eq!(
            anchor_for("banana", &m, PILL.0, PILL.1),
            anchor_bottom_center(&m, PILL.0, PILL.1)
        );
    }

    #[test]
    fn anchor_lands_centered_on_the_monitor() {
        let m = monitor(0, 0, 1920, 1080, "main");
        let (x, y) = anchor_center(&m, PILL.0, PILL.1);
        assert_eq!(x, (1920 - 208) / 2);
        assert_eq!(y, (1080 - 64) / 2);
        // negative-origin monitors center the same way
        let west = monitor(-2560, 0, 2560, 1440, "west");
        let (x, y) = anchor_center(&west, PILL.0, PILL.1);
        assert_eq!(x, -2560 + (2560 - 208) / 2);
        assert_eq!(y, (1440 - 64) / 2);
    }
}
