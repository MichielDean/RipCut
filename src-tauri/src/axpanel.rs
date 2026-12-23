//! macOS Accessibility permission status for the in-app first-run panel.
//!
//! The bezel queries `ax_panel_status` on startup and while untrusted; the
//! card it renders explains the permission, deep-links straight to the
//! Accessibility pane and can raise the native macOS prompt. The prompt is
//! raised by relaunching this binary with `--accessibility-prompt` (a
//! short-lived child of the app bundle): the in-process
//! `AXIsProcessTrustedWithOptions` call segfaults inside HIServices/objc in
//! this Tauri context (seen on macOS 26), and a same-bundle child keeps TCC
//! attribution on RipCut itself — prompting from a separate helper binary
//! would register the grant under the helper and leave RipCut missing from
//! the Accessibility list.

#[cfg(target_os = "macos")]
use crate::diag;
#[cfg(target_os = "macos")]
use crate::keyhook;
use serde::Serialize;

#[derive(Serialize)]
pub struct AxPanelStatus {
    /// macOS Accessibility trust for this process (always true on other
    /// platforms, so the card never renders there).
    pub trusted: bool,
    /// True when the app runs from a randomized App-Translocation path:
    /// macOS runs quarantined apps launched outside /Applications from
    /// there, and a grant recorded against that path does not survive the
    /// next launch.
    pub translocated: bool,
    /// True when the app bundle lives under /Applications, where a TCC
    /// grant sticks.
    pub in_applications: bool,
}

fn status_from_exe(trusted: bool, exe: &std::path::Path) -> AxPanelStatus {
    let exe = exe.to_string_lossy().to_string();
    AxPanelStatus {
        trusted,
        translocated: exe.contains("AppTranslocation"),
        in_applications: exe.starts_with("/Applications/"),
    }
}

#[cfg(target_os = "macos")]
fn trusted_now() -> bool {
    #[cfg(target_os = "macos")]
    unsafe {
        keyhook::ax_is_process_trusted_raw() && CGPreflightListenEventAccess()
    }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    /// Raises the Input Monitoring prompt, attributed to this app bundle —
    /// Apple's supported in-process request API for event-tap listening.
    fn CGRequestListenEventAccess() -> bool;
}

#[cfg(not(target_os = "macos"))]
fn trusted_now() -> bool {
    true
}

/// Trust summary used at startup, before the webview exists: whether the
/// first-run permission card must own the screen. Cheap preflight (never
/// prompts).
#[cfg(target_os = "macos")]
pub fn initially_trusted() -> bool {
    trusted_now()
}

/// Current Accessibility trust plus the location facts the panel needs to
/// explain a grant that will not stick.
#[tauri::command]
pub fn ax_panel_status() -> AxPanelStatus {
    let exe = std::env::current_exe().unwrap_or_default();
    status_from_exe(trusted_now(), &exe)
}

/// Open System Settings directly on the Privacy → Accessibility pane
/// (better landing spot than the native prompt's own Open Settings
/// button, which opens a generic pane).
#[tauri::command]
pub fn ax_open_pane() {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .spawn();
    }
}

/// Raise both macOS prompts the app needs, attributed to the RipCut bundle:
/// Input Monitoring (in-process, Apple's supported request API) and
/// Accessibility (a short-lived copy of this app binary — see module docs
/// for why). No-op on other platforms.
#[tauri::command]
pub fn ax_request_trust(app: tauri::AppHandle<tauri::Wry>) {
    #[cfg(target_os = "macos")]
    {
        unsafe {
            CGRequestListenEventAccess();
        }
        match std::env::current_exe() {
            Ok(exe) => {
                // The child lives until the user answers the prompt; reap
                // it off the command thread so no zombie rows up.
                let child = std::process::Command::new(exe)
                    .arg("--accessibility-prompt")
                    .spawn();
                match child {
                    Ok(mut child) => {
                        let app = app.clone();
                        std::thread::spawn(move || {
                            let line = match child.wait() {
                                Ok(status) => {
                                    format!("accessibility prompt child exit: {status}")
                                }
                                Err(e) => format!("accessibility prompt child wait failed: {e}"),
                            };
                            diag::app_log(&app, &line);
                        });
                    }
                    Err(e) => {
                        diag::app_log(
                            &app,
                            &format!("could not raise the accessibility prompt: {e}"),
                        );
                    }
                }
            }
            Err(e) => {
                diag::app_log(
                    &app,
                    &format!("current_exe unreadable; skipping accessibility prompt: {e}"),
                );
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_bundle_in_applications_is_not_translocated() {
        let s = status_from_exe(
            false,
            std::path::Path::new("/Applications/RipCut.app/Contents/MacOS/RipCut"),
        );
        assert!(s.in_applications);
        assert!(!s.translocated);
    }

    #[test]
    fn cargo_run_binary_is_in_applications_false() {
        let s = status_from_exe(
            false,
            std::path::Path::new("/Users/dev/ripcut/src-tauri/target/release/ripcut"),
        );
        assert!(!s.in_applications);
        assert!(!s.translocated);
    }

    #[test]
    fn translocated_path_is_detected() {
        let s = status_from_exe(
            false,
            std::path::Path::new(
                "/private/var/folders/xx/AppTranslocation/d/RipCut.app/Contents/MacOS/RipCut",
            ),
        );
        assert!(s.translocated);
        assert!(!s.in_applications);
    }
}
