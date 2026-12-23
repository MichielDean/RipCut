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
    // SAFETY: plain FFI queries without prompting; see keyhook_macos.
    // Two services gate the app: Accessibility (sending keystrokes /
    // AppleEvents) and Input Monitoring (CGEventTap listening for the
    // global hotkey). The tap's own macOS prompt fires at startup, so the
    // card must reflect BOTH or it vanishes while hotkeys still fail.
    // SAFETY: plain FFI query without prompting; see keyhook_macos.
    unsafe {
        keyhook::ax_is_process_trusted_raw()
            && (CGPreflightListenEventAccess() != 0)
    }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    /// Raises the Input Monitoring prompt, attributed to this app bundle —
    /// Apple's supported in-process request API for event-tap listening.
    fn CGRequestListenEventAccess() -> bool;
}

#[cfg(not(target_os = "macos"))]
fn trusted_now() -> bool {
    true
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
pub fn ax_request_trust() {
    #[cfg(target_os = "macos")]
    {
        unsafe {
            CGRequestListenEventAccess();
        }
        let exe = std::env::current_exe().unwrap_or_default();
        let _ = std::process::Command::new(exe)
            .arg("--accessibility-prompt")
            .spawn();
    }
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
