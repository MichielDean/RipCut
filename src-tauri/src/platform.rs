//! Linux session plumbing: runtime detection, Wayland fallbacks for global
//! shortcuts (xdg-desktop-portal GlobalShortcuts) and paste-back, plus the
//! status the bezel surfaces to the user.
//!
//! X11 stays the primary Linux target: the plugin path (global_hotkey over
//! X11) and enigo paste behave exactly as before. On a Wayland session the
//! plugin registration is skipped and the portal owns the hotkeys; paste
//! injection tries native-Wayland emulators (ydotool, wtype) before the
//! XWayland enigo path, because a native Wayland window never receives X11
//! synthetic keys.

use std::sync::{Arc, Mutex};

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct PlatformStatus {
    /// os: macos | windows | linux
    pub platform: String,
    /// linux display session: x11 | wayland | unknown
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// how global shortcuts currently work: native | portal | unavailable
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shortcuts: Option<String>,
    /// paste-back mechanism that will be tried: enigo | ydotool | wtype
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paste: Option<String>,
}

pub type StatusCell = Arc<Mutex<PlatformStatus>>;

/// Shared enigo paste simulation: release Shift (the user just released the
/// chord), press the chord modifier, click v, release. Linux pastes with
/// Ctrl, macOS pastes with Cmd. `init_error_prefix` keeps each caller's
/// existing diagnostics text ("enigo init: " on Linux).
pub fn enigo_paste(modifier: enigo::Key, init_error_prefix: &str) -> Result<(), String> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    let mut enigo =
        Enigo::new(&Settings::default()).map_err(|e| format!("{init_error_prefix}{e}"))?;
    let _ = enigo.key(Key::Shift, Direction::Release);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(modifier, Direction::Press);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(Key::Unicode('v'), Direction::Click);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(modifier, Direction::Release);
    Ok(())
}

/// Warm up the app's own AppleEvents grant for System Events with a
/// harmless probe, retrying (bounded) until tccd accepts it -- a fresh
/// kTCCServiceAppleEvents insert is denied for tens of seconds on macOS
/// (documented tccd warm-up), and a paste that races that window sends
/// its keystroke through the raw-CGEvent fallback, which verified dead
/// in the mac e2e artifacts. Runs in the background at startup.
#[cfg(target_os = "macos")]
pub fn mac_warm_apple_events() {
    std::thread::spawn(|| {
        let probe = r#"tell application "System Events" to get name of first application process"#;
        let attempt_wait = std::time::Duration::from_secs(5);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            let ok = std::process::Command::new("osascript")
                .arg("-e")
                .arg(probe)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                crate::diag::tap_log("mac: appleevents grant live (system events probe ok)");
                return;
            }
            if std::time::Instant::now() >= deadline {
                crate::diag::tap_log("mac: appleevents probe never succeeded within 120s");
                return;
            }
            std::thread::sleep(attempt_wait);
        }
    });
}

/// One keystroke into one process, through System Events (the mechanism
/// every passing mac paste has used). Requires the app's AppleEvents
/// grant for System Events (kTCCServiceAppleEvents) -- granted alongside
/// the accessibility grant in the e2e TCC provisioning, and a one-time
/// macOS prompt for real users.
#[cfg(target_os = "macos")]
fn mac_ax_paste(pid: i32) -> Result<(), String> {
    let script = format!(
        "tell application \"System Events\" to tell (first application process whose unix id is {pid}) to keystroke \"v\" using {{command down}}"
    );
    let out = std::process::Command::new("osascript")
        .arg("-e")
        .arg(&script)
        .output()
        .map_err(|e| format!("osascript spawn: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "osascript exit {:?}: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

// On Linux the fallbacks below cover every backend, so this only has a
// caller on macOS/Windows status paths.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

// ── mac: explicit focus restoration (Flycut model) ─────────────────────
// The bezel takes focus when it opens (unlike Flycut, which never
// activates its app), so hiding alone does not return keyboard focus —
// proven in every mac e2e artifact (frontmost sat on ripcut through the
// paste). The app therefore snapshots the frontmost process at bezel-open
// and re-activates it explicitly at paste time, the same
// reactivate-current-running-application move Flycut uses for its menu
// search path.

#[cfg(target_os = "macos")]
static LAST_FRONT_PID: std::sync::Mutex<Option<i32>> = std::sync::Mutex::new(None);

/// Snapshot the current frontmost application's pid (bezel-open, before
/// the bezel takes focus).
#[cfg(target_os = "macos")]
pub fn mac_remember_frontmost() {
    let pid = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        objc2_app_kit::NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| a.processIdentifier())
    }))
    .ok()
    .flatten();
    if let Ok(mut slot) = LAST_FRONT_PID.lock() {
        *slot = pid;
    }
    crate::diag::tap_log(&format!("mac: bezel-open frontmost snapshot: {pid:?}"));
}

/// Re-activate the snapshotted frontmost application and wait (bounded)
/// until it actually holds frontmost; returns its pid when it does. The
/// snapshot is consumed.
#[cfg(target_os = "macos")]
pub fn mac_reactivate_frontmost() -> Option<i32> {
    let pid = LAST_FRONT_PID
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    let Some(pid) = pid else {
        crate::diag::tap_log("mac: no frontmost snapshot to reactivate");
        return None;
    };
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .map(|app| {
                #[allow(deprecated)] // ignoringOtherApps is a no-op on macOS 14; the plain activation still works
                app.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::ActivateIgnoringOtherApps)
            })
            .unwrap_or(false)
    }))
    .unwrap_or(false);
    crate::diag::tap_log(&format!("mac: reactivate pid={pid}: {ok}"));
    if !ok {
        return None;
    }
    // wait for the activation to land: NSWorkspace frontmost == pid
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let front = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            objc2_app_kit::NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|a| a.processIdentifier())
        }))
        .ok()
        .flatten();
        if front == Some(pid) {
            crate::diag::tap_log(&format!("mac: frontmost handed to pid {pid}"));
            return Some(pid);
        }
        if std::time::Instant::now() >= deadline {
            crate::diag::tap_log(&format!(
                "mac: reactivation wait timed out (frontmost {front:?})"
            ));
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The mac paste-back injection, lifted from the Flycut/Jumpcut recipe that
/// has delivered Cmd+V into real apps for 15 years (AppController.m
/// fakeCommandV): a raw CGEvent from the combined-session state, posted at
/// the HID tap with the logical command flag AND the device-level
/// left-command bit (0x08) some apps require to treat a synthetic chord as
/// real hardware. enigo posts the logical flag only, and its paste
/// verified dead in every mac e2e run (pasting Ok(()) yet no delivery).
#[cfg(target_os = "macos")]
pub fn flycut_paste(target_pid: Option<i32>) -> Result<(), String> {
    use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

    const KVK_ANSI_V: u16 = 9; // keyboard-layout-independent on US ANSI
    // CGEvent::new_keyboard_event consumes its source, so each event gets
    // its own handle of the same combined-session state
    let down = CGEvent::new_keyboard_event(
        CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
            .map_err(|_| "cg event source unavailable".to_string())?,
        KVK_ANSI_V,
        true,
    )
    .map_err(|_| "cmd+v keydown event failed".to_string())?;
    // kCGEventFlagMaskCommand | NX_DEVICELCMDKEYMASK: some apps want the
    // device bit set for one of the command keys (Flycut fakeKey comment)
    down.set_flags(
        CGEventFlags::CGEventFlagCommand | CGEventFlags::from_bits_retain(0x000008),
    );
    match target_pid {
        // The accessibility (Apple Event) dispatch is the only channel that
        // has verifiably delivered a paste into the e2e target: CGEvent
        // variants (HID tap, enigo logical flags, post_to_pid) verified
        // dead across five instrumented runs while the osascript
        // process-targeted keystroke landed every time. The CGEvent path
        // below stays as the fallback (and for apps without the grant).
        Some(pid) => match mac_ax_paste(pid) {
            Ok(()) => return Ok(()),
            Err(e) => {
                crate::diag::tap_log(&format!("mac: ax paste failed ({e}); trying cgevent"));
                down.post_to_pid(pid);
            }
        },
        None => down.post(CGEventTapLocation::HID),
    }
    // a real key has a beat between down and up; two back-to-back posts
    // can be collapsed before the app's event loop sees the press
    std::thread::sleep(std::time::Duration::from_millis(50));
    let up = CGEvent::new_keyboard_event(
        CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
            .map_err(|_| "cg event source unavailable".to_string())?,
        KVK_ANSI_V,
        false,
    )
    .map_err(|_| "cmd+v keyup event failed".to_string())?;
    match target_pid {
        Some(pid) => up.post_to_pid(pid),
        None => up.post(CGEventTapLocation::HID),
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub mod linux {

    use super::PlatformStatus;

    /// Which display session is the app actually in? A Wayland session is
    /// detected from the compositor's socket; X11 from DISPLAY. Under
    /// XWayland both exist and the compositor is always Wayland.
    pub fn session_name() -> &'static str {
        match (
            std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var_os("WAYLAND_SOCKET").is_some(),
            std::env::var_os("DISPLAY").is_some(),
        ) {
            (Some("wayland"), _, _) => "wayland",
            (Some("x11"), _, _) => "x11",
            (_, true, _) => "wayland",
            (_, false, true) => "x11",
            _ => "unknown",
        }
    }

    pub fn session_is_wayland() -> bool {
        session_name() == "wayland"
    }

    /// Checks PATH for an external helper (the paste emulators live outside
    /// the app bundle).
    pub fn on_path(cmd: &str) -> bool {
        std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(cmd).exists()))
            .unwrap_or(false)
    }

    /// Paste-back mechanism that would be chosen right now:
    /// Wayland → ydotool → wtype → enigo (XWayland only);
    /// X11 → enigo, then the Wayland emulators as fallback.
    pub fn paste_mechanism() -> &'static str {
        if session_is_wayland() {
            if on_path("ydotool") {
                "ydotool"
            } else if on_path("wtype") {
                "wtype"
            } else {
                "enigo"
            }
        } else {
            "enigo"
        }
    }

    /// Paste-back: the caller has already written the selection to the
    /// clipboard; this releases Shift (the user just released the chord) and
    /// simulates Ctrl+V into the focused app. Returns the mechanism used.
    pub fn paste_back() -> Result<&'static str, String> {
        let wayland = session_is_wayland();
        if wayland {
            if try_ydotool() {
                return Ok("ydotool");
            }
            if try_wtype() {
                return Ok("wtype");
            }
        }
        // X11 (primary) and XWayland fallback; on bare Wayland without
        // helpers this fails with a diagnostic for the status line.
        match simulate_via_enigo() {
            Ok(()) => Ok("enigo"),
            Err(e) if wayland => Err(format!(
                "paste unavailable on wayland: {e} (install ydotool or wtype)"
            )),
            Err(e) => Err(format!("paste failed: {e}")),
        }
    }

    fn simulate_via_enigo() -> Result<(), String> {
        super::enigo_paste(enigo::Key::Control, "enigo init: ")
    }

    /// ydotool presses keys through uinput: it reaches every app, native or
    /// XWayland, but needs ydotoold running with access to /dev/uinput.
    fn try_ydotool() -> bool {
        on_path("ydotool")
            && std::process::Command::new("ydotool")
                // 29 = left Ctrl, 47 = V (Linux keycodes)
                .args(["key", "29:1", "47:1", "47:0", "29:0"])
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
    }

    /// wtype uses zwp_virtual_keyboard_v1: compositor-adjacent and simple,
    /// but only wlroots-style compositors implement it (KDE/GNOME do not).
    fn try_wtype() -> bool {
        on_path("wtype")
            && std::process::Command::new("wtype")
                .args(["-M", "ctrl", "-k", "v", "-p", "v", "-m", "ctrl"])
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
    }

    pub fn base_status() -> PlatformStatus {
        PlatformStatus {
            platform: "linux".into(),
            session: Some(session_name().into()),
            shortcuts: None,
            paste: Some(paste_mechanism().into()),
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    pub enum PortalOutcome {
        /// portal session created and shortcuts bound, listener running
        Bound,
        /// no capable portal, or the bind was refused
        Failed,
    }

    /// Sets up the portal fallback: creates the session, binds the shortcuts
    /// (the compositor may show a one-time confirm dialog), then keeps an
    /// Activated listener alive for the app's lifetime. The session proxy is
    /// owned by that listener task: dropping it ends the shortcuts.
    pub async fn portal_run(
        app: tauri::AppHandle<tauri::Wry>,
        triggers: Vec<(String, String)>, // (role id, xdg trigger), "main"/"prev"/"next"
        status_cell: super::StatusCell,
    ) -> PortalOutcome {
        use ashpd::desktop::global_shortcuts::{
            BindShortcutsOptions, GlobalShortcuts, NewShortcut,
        };
        use ashpd::desktop::CreateSessionOptions;

        let outcome = async {
            let proxy = GlobalShortcuts::new()
                .await
                .map_err(|e| format!("portal: {e}"))?;
            let session = proxy
                .create_session(CreateSessionOptions::default())
                .await
                .map_err(|e| format!("create_session: {e}"))?;

            let shortcuts: Vec<NewShortcut> = triggers
                .iter()
                .map(|(id, trigger)| {
                    NewShortcut::new(id.clone(), description_for(id))
                        .preferred_trigger(Some(trigger.as_str()))
                })
                .collect();
            proxy
                .bind_shortcuts(
                    &session,
                    &shortcuts,
                    None::<&ashpd::WindowIdentifier>,
                    BindShortcutsOptions::default(),
                )
                .await
                .map_err(|e| format!("bind_shortcuts: {e}"))?;

            let activated = proxy
                .receive_activated()
                .await
                .map_err(|e| format!("activated signal: {e}"))?;

            // Roles cross from the async signal stream to the same blocking
            // worker loop shape the X11 hook worker uses.
            let (listener_tx, listener_rx) =
                tokio::sync::mpsc::channel::<crate::keyrouter::Role>(8);
            tauri::async_runtime::spawn(async move {
                use futures_util::StreamExt;
                let mut activated = activated;
                // Hold the session for the app's lifetime: dropping it
                // unbinds every shortcut.
                let _session = session;
                while let Some(event) = activated.next().await {
                    let Some(role) = crate::keyrouter::Role::parse(event.shortcut_id()) else {
                        continue;
                    };
                    if listener_tx.send(role).await.is_err() {
                        break;
                    }
                }
            });
            std::thread::spawn(move || {
                let mut listener_rx = listener_rx;
                while let Some(role) = listener_rx.blocking_recv() {
                    crate::executor::dispatch_role(&app, role);
                }
            });

            if let Ok(mut s) = status_cell.lock() {
                s.shortcuts = Some("portal".into());
            }
            Ok::<PortalOutcome, String>(PortalOutcome::Bound)
        }
        .await;

        match outcome {
            Ok(o) => o,
            Err(e) => {
                log::warn!("portal shortcuts failed: {e}");
                if let Ok(mut s) = status_cell.lock() {
                    s.shortcuts = Some("unavailable".into());
                }
                PortalOutcome::Failed
            }
        }
    }

    fn description_for(id: &str) -> String {
        match id {
            "main" => "Show the RipCut bezel (press again to walk back)".into(),
            "prev" => "Walk back one position in the RipCut bezel".into(),
            "next" => "Walk forward one position in the RipCut bezel".into(),
            other => format!("RipCut {other}"),
        }
    }

    pub fn xdg_trigger(desc: &str) -> String {
        // Preferred path: build from the one parsed hotkey grammar.
        // Fallback path: descriptions the grammar refuses (a NUM-flavoured
        // chord, stray empty tokens, anything else) convert token-by-token
        // exactly like the pre-grammar converter, so no saved setting that
        // used to produce a binding degrades to a raw invalid string; the
        // compositor dialog stays the escape hatch for garbage.
        if let Some(hotkey) = crate::settings::Hotkey::parse(desc) {
            return hotkey
                .modifiers
                .iter()
                .map(|modifier| match modifier {
                    crate::settings::HotkeyModifier::Ctrl => "CTRL".to_string(),
                    crate::settings::HotkeyModifier::Cmd => "LOGO".to_string(),
                    crate::settings::HotkeyModifier::Shift => "SHIFT".to_string(),
                    crate::settings::HotkeyModifier::Alt => "ALT".to_string(),
                })
                .chain(
                    hotkey
                        .key
                        .iter()
                        .map(|key| match key.to_lowercase().as_str() {
                            "enter" | "return" => "Return".to_string(),
                            "esc" | "escape" => "Escape".to_string(),
                            "left" => "Left".to_string(),
                            "right" => "Right".to_string(),
                            "up" => "Up".to_string(),
                            "down" => "Down".to_string(),
                            "space" => "Space".to_string(),
                            "tab" => "Tab".to_string(),
                            other => other.to_string(),
                        }),
                )
                .collect::<Vec<String>>()
                .join("+");
        }
        log::warn!("xdg_trigger: {desc:?} outside the hotkey grammar; converting token-by-token");
        desc.split('+')
            .filter(|p| !p.trim().is_empty())
            .map(|p| {
                let lowered = p.trim().to_lowercase();
                match lowered.as_str() {
                    "ctrl" | "control" => "CTRL".to_string(),
                    "cmd" | "command" | "super" | "meta" | "win" => "LOGO".to_string(),
                    "alt" | "opt" | "option" => "ALT".to_string(),
                    "shift" => "SHIFT".to_string(),
                    "num" => "NUM".to_string(),
                    "enter" | "return" => "Return".to_string(),
                    "esc" | "escape" => "Escape".to_string(),
                    "left" => "Left".to_string(),
                    "right" => "Right".to_string(),
                    "up" => "Up".to_string(),
                    "down" => "Down".to_string(),
                    "space" => "Space".to_string(),
                    "tab" => "Tab".to_string(),
                    other => other.to_string(),
                }
            })
            .collect::<Vec<String>>()
            .join("+")
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn xdg_trigger_fallback_converts_grammar_refusals() {
            // the fallback keeps the pre-grammar behavior for descriptions
            // the grammar refuses: NUM chords, stray empty tokens, garbage
            assert_eq!(xdg_trigger("Num+3"), "NUM+3");
            assert_eq!(xdg_trigger("Ctrl++V"), "CTRL+v");
            assert_eq!(xdg_trigger("Banana"), "banana"); // unknown keys lowercase, like the pre-grammar converter
        }

        #[test]
        fn xdg_trigger_converts_settings_chords() {
            assert_eq!(xdg_trigger("Ctrl+Shift+V"), "CTRL+SHIFT+v");
            assert_eq!(xdg_trigger("Ctrl+Shift+Left"), "CTRL+SHIFT+Left");
            assert_eq!(xdg_trigger("Cmd+Shift+C"), "LOGO+SHIFT+c");
            assert_eq!(xdg_trigger("Alt+3"), "ALT+3");
            assert_eq!(xdg_trigger("control+return"), "CTRL+Return");
            assert_eq!(xdg_trigger("Control"), "CTRL");
        }
    }
}

/// Starts the portal fallback on the async runtime and records the outcome
/// in the status cell. Only meaningful on a Wayland session.
#[cfg(target_os = "linux")]
pub fn spawn_portal_fallback(
    app: tauri::AppHandle<tauri::Wry>,
    settings: &crate::settings::Settings,
    status_cell: StatusCell,
) {
    let triggers = crate::keyrouter::Role::ALL
        .iter()
        .map(|role| {
            (
                role.portal_name().to_string(),
                linux::xdg_trigger(settings.hotkey_desc(*role)),
            )
        })
        .collect::<Vec<_>>();
    tauri::async_runtime::spawn(async move {
        let outcome = linux::portal_run(app, triggers, status_cell.clone()).await;
        if outcome == linux::PortalOutcome::Failed {
            log::warn!(
                "wayland: global shortcuts unavailable; use the tray menu to show the bezel"
            );
        }
    });
}

/// Managed cell holding the current status; the portal task updates it
/// asynchronously after setup.
#[cfg(target_os = "linux")]
pub fn status_cell() -> StatusCell {
    Arc::new(Mutex::new(linux::base_status()))
}

#[cfg(not(target_os = "linux"))]
pub fn status_cell() -> StatusCell {
    Arc::new(Mutex::new(PlatformStatus {
        platform: current_platform().to_string(),
        ..Default::default()
    }))
}

/// Command the bezel reads: it shows a small mode line on Linux only.
#[tauri::command]
pub fn platform_status(cell: tauri::State<'_, StatusCell>) -> PlatformStatus {
    cell.lock().unwrap().clone()
}
