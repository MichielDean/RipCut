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

use std::sync::atomic::{AtomicBool, Ordering};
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

#[cfg(target_os = "linux")]
pub mod linux {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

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
            (Some(s), _, _) if s == "wayland" => "wayland",
            (Some(s), _, _) if s == "x11" => "x11",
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
            .map(|paths| {
                std::env::split_paths(&paths).any(|dir| dir.join(cmd).exists())
            })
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
        use enigo::{Direction, Enigo, Key, Keyboard, Settings};
        let mut enigo =
            Enigo::new(&Settings::default()).map_err(|e| format!("enigo init: {e}"))?;
        let _ = enigo.key(Key::Shift, Direction::Release);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let _ = enigo.key(Key::Control, Direction::Press);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let _ = enigo.key(Key::Unicode('v'), Direction::Click);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let _ = enigo.key(Key::Control, Direction::Release);
        Ok(())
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
        overlay_visible: Arc<AtomicBool>,
        paste_armed: Arc<AtomicBool>,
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
            let (listener_tx, listener_rx) = tokio::sync::mpsc::channel::<u8>(8);
            tauri::async_runtime::spawn(async move {
                use futures_util::StreamExt;
                let mut activated = activated;
                // Hold the session for the app's lifetime: dropping it
                // unbinds every shortcut.
                let _session = session;
                while let Some(event) = activated.next().await {
                    let role = match event.shortcut_id() {
                        "main" => 0u8,
                        "prev" => 1u8,
                        "next" => 2u8,
                        _ => continue,
                    };
                    if listener_tx.send(role).await.is_err() {
                        break;
                    }
                }
            });
            std::thread::spawn(move || {
                let mut listener_rx = listener_rx;
                while let Some(role) = listener_rx.blocking_recv() {
                    super::dispatch_role(&app, role, &overlay_visible, &paste_armed);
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

    /// Converts a settings hotkey description ("Ctrl+Shift+V") to the XDG
    /// shortcuts-spec trigger format: uppercase modifier names (CTRL, ALT,
    /// SHIFT, NUM, LOGO) plus the xkbcommon keysym name for the key ("v",
    /// "Left", "Return"), joined by '+' per the XDG shortcuts spec. Anything
    /// unparseable stays editable in the compositor's binding dialog.
    pub fn xdg_trigger(desc: &str) -> String {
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

/// One bezel action dispatcher shared by the plugin handler (X11/mac/win)
/// and the Wayland portal listener, so both paths behave identically.
/// Role 0 = main chord (show/cycle), 1 = prev, 2 = next.
pub fn dispatch_role(
    app: &tauri::AppHandle<tauri::Wry>,
    role: u8,
    overlay_visible: &Arc<AtomicBool>,
    paste_armed: &Arc<AtomicBool>,
) {
    use tauri::{Emitter, Manager};

    let state: tauri::State<crate::AppState> = app.state();
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let visible = window.is_visible().unwrap_or(false);
    match role {
        1 => {
            if visible {
                state.step_back();
                crate::emit_view(app, &state);
            }
        }
        2 => {
            if visible {
                state.step_forward();
                crate::emit_view(app, &state);
            }
        }
        0 => {
            if visible {
                state.step_back();
                let _ = window.emit(crate::STEP_EVENT, ());
                crate::emit_view(app, &state);
            } else {
                #[cfg(target_os = "windows")]
                crate::capture_foreground();
                let _ = window.emit(crate::SHOW_EVENT, ());
                crate::emit_view(app, &state);
                window.show().ok();
                #[cfg(target_os = "macos")]
                window.set_focus().ok();
                // Linux bezel keys live in the webview (Flycut model): the
                // bezel must take focus so the webview's key handlers drive
                // digits/arrows/Enter — there is no global hook on Linux.
                #[cfg(target_os = "linux")]
                window.set_focus().ok();
                overlay_visible.store(true, Ordering::SeqCst);
                paste_armed.store(true, Ordering::SeqCst);
            }
        }
        _ => {}
    }
}

/// Starts the portal fallback on the async runtime and records the outcome
/// in the status cell. Only meaningful on a Wayland session.
#[cfg(target_os = "linux")]
pub fn spawn_portal_fallback(
    app: tauri::AppHandle<tauri::Wry>,
    hotkeys: (String, String, String),
    overlay_visible: Arc<AtomicBool>,
    paste_armed: Arc<AtomicBool>,
    status_cell: StatusCell,
) {
    let triggers = vec![
        ("main".to_string(), linux::xdg_trigger(&hotkeys.0)),
        ("prev".to_string(), linux::xdg_trigger(&hotkeys.1)),
        ("next".to_string(), linux::xdg_trigger(&hotkeys.2)),
    ];
    tauri::async_runtime::spawn(async move {
        let outcome = linux::portal_run(
            app,
            triggers,
            overlay_visible,
            paste_armed,
            status_cell.clone(),
        )
        .await;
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
