//! macOS Accessibility permission status for the in-app first-run panel.
//!
//! The bezel queries `ax_panel_status` on startup and while untrusted; the
//! card it renders explains the permission and deep-links straight to the
//! two panes the user must add RipCut to (Accessibility and Input
//! Monitoring). There is no programmatic prompt: the former
//! `AXIsProcessTrustedWithOptions` prompting segfaulted inside
//! HIServices/objc — the root cause was passing a pointer to the
//! core-foundation CFDictionary *wrapper struct* instead of the real
//! CFDictionaryRef — and that whole prompt mechanism was removed in favor
//! of the pane links. Permission raising is a job for System Settings.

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
    unsafe { keyhook::ax_is_process_trusted_raw() && CGPreflightListenEventAccess() }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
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

/// Open System Settings directly on the Privacy → Accessibility pane.
#[tauri::command]
pub fn ax_open_pane() {
    open_pane("com.apple.preference.security?Privacy_Accessibility");
}

/// Open System Settings directly on the Privacy → Input Monitoring pane.
#[tauri::command]
pub fn ax_open_input_pane() {
    open_pane("com.apple.preference.security?Privacy_ListenEvent");
}

#[cfg(target_os = "macos")]
fn open_pane(url_suffix: &str) {
    let _ = std::process::Command::new("open")
        .arg(format!("x-apple.systempreferences:{url_suffix}"))
        .spawn();
}

#[cfg(not(target_os = "macos"))]
fn open_pane(_url_suffix: &str) {}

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
