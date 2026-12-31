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

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder, Wry};

pub const PILL_LABEL: &str = "pill";

/// Full and compact sizes in logical pixels. A take starts compact —
/// a small rounded bar — and grows to the full waveform pill once the
/// mic produces audio; terminal stages run full width so their text
/// fits. The pill body is rendered inset by PADDING_PX so the frame
/// edges stay click-through; the frontend draws with the same constant.
pub const PILL_FULL_WIDTH: f64 = 320.0;
pub const PILL_COMPACT_WIDTH: f64 = 120.0;
pub const PILL_HEIGHT: f64 = 72.0;
/// Interactive-body inset from the window frame, logical pixels. Keep both
/// sides (Rust + `src/Pill.tsx`) on this one value.
pub const PADDING_PX: i32 = 12;

/// How often the click-through poll re-evaluates the cursor: fast enough
/// that a hover on the pill feels instant. The pill lives only during
/// takes, so the loop idles whenever the window is hidden.
const POLL_INTERVAL: Duration = Duration::from_millis(30);

/// How long each non-live stage stays on screen before the window hides.
/// Delivered deserves a beat; an error is worth reading; a discard or
/// cancel vanishes at once.
const DISMISS_DELIVERED: Duration = Duration::from_millis(1300);
const DISMISS_ERROR: Duration = Duration::from_millis(4000);
/// The server-not-responding state stays past the error window: the
/// retry/backoff ran, and this is the cooldown the user sees (#187).
const DISMISS_UNAVAILABLE: Duration = Duration::from_millis(8000);
const DISMISS_DISCARDED: Duration = Duration::from_millis(250);

/// Persisted drag destination: the monitor name it landed on plus the
/// absolute physical position. Restored whenever the pill appears on that
/// monitor (launches included).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PillPosition {
    pub monitor: String,
    pub x: i32,
    pub y: i32,
}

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

/// The pill's default spots (pill_placement): center is the default —
/// the take's HUD sits where the eyes already are; the corners are the
/// classic HUD docks. A remembered drag position overrides all three.
fn anchor_center(m: &MonitorRect, pill_w: i32, pill_h: i32) -> (i32, i32) {
    (m.x + (m.width - pill_w) / 2, m.y + (m.height - pill_h) / 2)
}

fn anchor_top_center(m: &MonitorRect, pill_w: i32, _pill_h: i32) -> (i32, i32) {
    (m.x + (m.width - pill_w) / 2, m.y + 24)
}

fn anchor_bottom_right(m: &MonitorRect, pill_w: i32, pill_h: i32) -> (i32, i32) {
    (m.x + m.width - pill_w - 24, m.y + m.height - pill_h - 24)
}

/// The default anchor for a placement value; an unknown value falls to
/// the center (the settings validation should make that unreachable).
fn anchor_for(placement: &str, m: &MonitorRect, pill_w: i32, pill_h: i32) -> (i32, i32) {
    match placement {
        "bottom-right" => anchor_bottom_right(m, pill_w, pill_h),
        "top-center" => anchor_top_center(m, pill_w, pill_h),
        _ => anchor_center(m, pill_w, pill_h),
    }
}

/// Clamp a point so the pill stays fully on the monitor.
fn clamp_into(x: i32, y: i32, pill_w: i32, pill_h: i32, m: &MonitorRect) -> (i32, i32) {
    (
        (x).clamp(m.x, m.x + m.width - pill_w),
        (y).clamp(m.y, m.y + m.height - pill_h),
    )
}

pub fn position_path(app: &AppHandle<Wry>) -> Option<std::path::PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("pill-geometry.json"))
}

fn load_position(app: &AppHandle<Wry>) -> Option<PillPosition> {
    let path = position_path(app)?;
    std::fs::read_to_string(path)
        .ok()
        .and_then(|body| serde_json::from_str(&body).ok())
}

fn save_position(app: &AppHandle<Wry>, position: &PillPosition) {
    let path = match position_path(app) {
        Some(path) => path,
        None => return,
    };
    if let Some(dir) = path.parent().map(|d| d.to_path_buf())
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        log::warn!("pill geometry dir create failed: {e}");
    }
    match serde_json::to_string(position) {
        Ok(body) => {
            if let Err(e) = std::fs::write(path, body) {
                log::warn!("pill geometry persist failed: {e}");
            }
        }
        Err(e) => log::error!("pill position serialize failed: {e}"),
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
    // Click-through starts in the poll below — and only while the window
    // is mapped. Calling set_ignore_cursor_events on an unrealized
    // (hidden) window panics tao's event loop (an input-shape request on
    // a None gtk handle), so the poll issues toggles for a visible
    // window only.
    spawn_click_through_poll(app.clone());
}

/// Places the pill for a take and shows it: the remembered position when
/// the cursor's monitor is where it was last dragged, otherwise the
/// monitor's center anchor (user stories 7/8: remembered start
/// position, cursor's monitor).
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
    // a take starts compact: the size read below is the compact window's
    // real size, and the grown pill keeps the center it started with
    // (set_mode_full's math)
    let _ = window.set_size(tauri::LogicalSize::new(PILL_COMPACT_WIDTH, PILL_HEIGHT));
    let pill_size = window.outer_size().unwrap_or_default();
    let pill_w = (pill_size.width as i32).max(1);
    let pill_h = (pill_size.height as i32).max(1);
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
        let restored = load_position(app);
        match restored {
            // restore only against named monitors: a name-less record or a
            // name-less real monitor can match the wrong screen
            Some(position) if !position.monitor.is_empty() && position.monitor == monitor.name => {
                clamp_into(position.x, position.y, pill_w, pill_h, &monitor)
            }
            _ => anchor_for(
                &app.try_state::<crate::settings::SettingsCell>()
                    .map(|cell| cell.with(|s| s.pill_placement.clone()))
                    .unwrap_or_else(|| "center".to_string()),
                &monitor,
                pill_w,
                pill_h,
            ),
        }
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

/// The dismissal the terminal stages share: stage → how long the pill
/// stays visible. `recording`/`stopping`/`transcribing` keep it up (the
/// take itself is the lifetime), so the caller passes only terminal ones.
pub fn stage_dismissal(stage: &str) -> Option<Duration> {
    match stage {
        "delivered" => Some(DISMISS_DELIVERED),
        "error" => Some(DISMISS_ERROR),
        // the server-unavailable state's cooldown is visible longer: the
        // backoff ran inside the transport, the pill is its face
        "unavailable" => Some(DISMISS_UNAVAILABLE),
        "discarded" | "cancelled" => Some(DISMISS_DISCARDED),
        _ => None,
    }
}

/// Schedules the hide for a terminal dictation stage, if one applies.
/// A stage with text to read (delivered, error, unavailable) renders
/// full width first — the compact start was the recording HUD, and the
/// final message deserves the room.
pub fn dismiss_on_stage(app: &AppHandle<Wry>, stage: &str) {
    if stage_dismissal(stage).is_some() && stage != "discarded" && stage != "cancelled" {
        expand_to_full(app);
    }
    if let Some(delay) = stage_dismissal(stage) {
        hide_soon(app, delay);
    }
}

/// The growth half of the pill's two sizes: from the compact start to
/// the full waveform pill, keeping the pill's center fixed so the bar
/// grows out from where the user is already looking. Clamped back onto
/// the monitor it sits on.
pub fn expand_to_full(app: &AppHandle<Wry>) {
    resize_to(app, PILL_FULL_WIDTH);
}

fn resize_to(app: &AppHandle<Wry>, width: f64) {
    let Some(window) = app.get_webview_window(PILL_LABEL) else {
        return;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let _ = window.set_size(tauri::LogicalSize::new(width, PILL_HEIGHT));
    let (Ok(size), Ok(pos)) = (window.outer_size(), window.outer_position()) else {
        return;
    };
    let center_x = pos.x as f64 / scale + size.width as f64 / scale / 2.0;
    let center_y = pos.y as f64 / scale + size.height as f64 / scale / 2.0;
    let mut x = (center_x - width / 2.0).round() as i32;
    let mut y = (center_y - PILL_HEIGHT / 2.0).round() as i32;
    // clamp onto the monitor under the pill's center when one claims it
    if let Ok(monitors) = app.available_monitors() {
        let cx = x + (width * scale) as i32 / 2;
        let cy = y + (PILL_HEIGHT * scale) as i32 / 2;
        let rect = monitors.into_iter().find(|m| {
            let (mx, my, mw, mh) = (
                m.position().x,
                m.position().y,
                m.size().width as i32,
                m.size().height as i32,
            );
            cx >= mx && cx < mx + mw && cy >= my && cy < my + mh
        });
        if let Some(m) = rect {
            let (w, h) = (
                (width * scale).round() as i32,
                (PILL_HEIGHT * scale).round() as i32,
            );
            let (mx, my, mw, mh) = (
                m.position().x,
                m.position().y,
                m.size().width as i32,
                m.size().height as i32,
            );
            x = x.clamp(mx, mx + mw - w);
            y = y.clamp(my, my + mh - h);
        }
    }
    if let Err(e) = window.set_position(PhysicalPosition::new(x, y)) {
        log::warn!("pill resize place failed: {e}");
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

/// Command target (lib.rs): the frontend reports its settled physical
/// position after a drag so the next take restores it. The pill's center
/// (not its drag corner) attributes the monitor, so a pill straddling a
/// boundary remembers the monitor it is visually on.
#[tauri::command]
pub fn remember_position(app: AppHandle<Wry>, x: i32, y: i32) -> Result<(), String> {
    let w = app.get_webview_window(PILL_LABEL);
    let (width, height) = w
        .and_then(|w| w.outer_size().ok())
        .map(|s| (s.width as i32, s.height as i32))
        .unwrap_or((PILL_FULL_WIDTH as i32, PILL_HEIGHT as i32));
    let center_x = x + width / 2;
    let center_y = y + height / 2;
    let monitors: Vec<MonitorRect> = app
        .available_monitors()
        .map_err(|e| format!("monitors unavailable: {e}"))?
        .into_iter()
        .map(|m| MonitorRect {
            name: m.name().map_or_else(String::new, |v| v.clone()),
            x: m.position().x,
            y: m.position().y,
            width: m.size().width as i32,
            height: m.size().height as i32,
        })
        .collect();
    let monitor =
        monitor_for(&monitors, center_x, center_y).and_then(|idx| monitors.get(idx).cloned());
    // A name-less monitor can never be matched back at restore time (Linux
    // can report empty names): record the position under an empty name and
    // restore treats it as "anchor fresh" instead of trusting wrong
    // coordinates.
    save_position(
        &app,
        &PillPosition {
            monitor: monitor.map(|m| m.name).unwrap_or_default(),
            x,
            y,
        },
    );
    Ok(())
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

    const PILL: (i32, i32) = (280, 72);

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
        assert_eq!(x, (1920 - 280) / 2);
        assert_eq!(y, 24);
        // bottom-right: the classic corner dock, off the edges
        let (x, y) = anchor_for("bottom-right", &m, PILL.0, PILL.1);
        assert_eq!(x, 1920 - 280 - 24);
        assert_eq!(y, 1080 - 72 - 24);
        // unknown values fall to the center
        assert_eq!(
            anchor_for("banana", &m, PILL.0, PILL.1),
            anchor_center(&m, PILL.0, PILL.1)
        );
    }

    #[test]
    fn anchor_lands_centered_on_the_monitor() {
        let m = monitor(0, 0, 1920, 1080, "main");
        let (x, y) = anchor_center(&m, PILL.0, PILL.1);
        assert_eq!(x, (1920 - 280) / 2);
        assert_eq!(y, (1080 - 72) / 2);
        // negative-origin monitors center the same way
        let west = monitor(-2560, 0, 2560, 1440, "west");
        let (x, y) = anchor_center(&west, PILL.0, PILL.1);
        assert_eq!(x, -2560 + (2560 - 280) / 2);
        assert_eq!(y, (1440 - 72) / 2);
    }

    #[test]
    fn clamp_keeps_pill_on_monitor() {
        let m = monitor(0, 0, 1000, 800, "m");
        let (x, y) = clamp_into(2000, 5000, PILL.0, PILL.1, &m);
        assert_eq!(x, 1000 - 280);
        assert_eq!(y, 800 - 72);
        // negative screens (monitor left of origin)
        let west = monitor(-2560, 0, 2560, 1440, "west");
        let (x, y) = clamp_into(-9999, -1, PILL.0, PILL.1, &west);
        assert_eq!(x, -2560);
        assert_eq!(y, 0);
    }

    #[test]
    fn dismissal_windows_match_stage_semantics() {
        assert_eq!(stage_dismissal("recording"), None);
        assert_eq!(stage_dismissal("stopping"), None);
        assert_eq!(stage_dismissal("delivered"), Some(DISMISS_DELIVERED));
        assert_eq!(stage_dismissal("error"), Some(DISMISS_ERROR));
        assert_eq!(stage_dismissal("discarded"), Some(DISMISS_DISCARDED));
        assert_eq!(stage_dismissal("cancelled"), Some(DISMISS_DISCARDED));
    }

    #[test]
    fn position_round_trips_through_json() {
        let pos = PillPosition {
            monitor: "DVI-0".into(),
            x: 1600,
            y: 990,
        };
        let json = serde_json::to_string(&pos).expect("serialize");
        let back: PillPosition = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, pos);
    }
}
