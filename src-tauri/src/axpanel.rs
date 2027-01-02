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
    unsafe { keyhook::ax_is_process_trusted_raw() && CGPreflightListenEventAccess() }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

#[cfg(not(target_os = "macos"))]
fn trusted_now() -> bool {
    true
}

/// Whether startup should fire the Input Monitoring registration request.
///
/// Contract (System Settings → Privacy & Security → Input Monitoring): the
/// pane lists an app only after it has called
/// `CGRequestListenEventAccess` at least once — preflight alone never
/// registers it (reproduced on macOS 27.2.1: v1.33.8 preflights on every
/// launch yet never appears in the pane, only Terminal's request is
/// listed). So the request fires exactly when the cheap preflight says
/// access is not yet granted; already-trusted startups never call it.
// only the macos caller exists; linux keeps the fn for the contract tests
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn should_request_input_monitoring(preflight_trusted: bool) -> bool {
    !preflight_trusted
}

/// Trust summary used at startup, before the webview exists: whether the
/// first-run permission card must own the screen. Cheap preflight (never
/// prompts).
#[cfg(target_os = "macos")]
pub fn initially_trusted() -> bool {
    trusted_now()
}

/// Fire the Input Monitoring registration request once per launch when
/// access is not already granted. The request both flags macOS to list
/// RipCut in the Input Monitoring pane and (macOS 27) raises the one-time
/// system notice pointing at that pane; the in-app card keeps deep-linking
/// there via ax_open_input_pane while the existing trust polling sees the
/// grant and dismisses the card. Idempotent at the decision level: the
/// call happens only on launches that start untrusted.
#[cfg(target_os = "macos")]
// One request per process: CGRequestListenEventAccess can surface a
// system prompt, so an untrusted launch must fire it exactly once, not
// on every callback path that consults the pane status.
static INPUT_MONITORING_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The diag line to log when the request did not grant: the Input
/// Monitoring pane registers an app via CGRequestListenEventAccess only
/// when TCC can attribute the call to a stable code-signing identity
/// (ad-hoc signatures never get a row; measured on macOS 15–27). Returns
/// None when nothing needs advising (request granted).
// only the macos caller exists; linux keeps the fn for the contract tests
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn advice_when_request_denied(granted: bool) -> Option<&'static str> {
    (!granted).then_some(
        "input monitoring: not granted; if the pane never lists RipCut, the build's \
code-signing identity is the usual cause (ad-hoc signatures cannot be attributed)",
    )
}

#[cfg(target_os = "macos")]
pub fn register_input_monitoring(app_handle: &tauri::AppHandle<tauri::Wry>) {
    use std::sync::atomic::Ordering;

    if INPUT_MONITORING_REQUESTED.swap(true, Ordering::Relaxed) {
        diag::app_log(
            app_handle,
            "input monitoring: request already fired this session; skipping repeat",
        );
        return;
    }
    let preflight = unsafe { CGPreflightListenEventAccess() };
    if should_request_input_monitoring(preflight) {
        let granted = unsafe { CGRequestListenEventAccess() };
        diag::app_log(
            app_handle,
            &format!("input monitoring: preflight={preflight} -> requested (granted={granted})"),
        );
        if let Some(advice) = advice_when_request_denied(granted) {
            diag::app_log(app_handle, advice);
        }
        keyhook::probe_listen_event_registration();
    } else {
        diag::app_log(
            app_handle,
            &format!("input monitoring: preflight={preflight}; no request"),
        );
    }
}

#[cfg(not(target_os = "macos"))]
pub fn register_input_monitoring(_app_handle: &tauri::AppHandle<tauri::Wry>) {}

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
    fn denied_request_advises_on_signing_identity() {
        let advice = advice_when_request_denied(false)
            .expect("a denied request must produce the identity advice");
        assert!(advice.contains("code-signing identity"));
        assert!(advice.to_lowercase().contains("ad-hoc"));
    }

    #[test]
    fn granted_request_advises_nothing() {
        assert!(advice_when_request_denied(true).is_none());
    }

    #[test]
    fn untrusted_preflight_requests_input_monitoring_registration() {
        // contract: without CGRequestListenEventAccess the app never
        // appears in the Input Monitoring pane, so an ungranted preflight
        // must lead to a request call
        assert!(should_request_input_monitoring(false));
    }

    #[test]
    fn trusted_preflight_skips_input_monitoring_request() {
        // already registered+granted: no repeat request on a fast launch
        assert!(!should_request_input_monitoring(true));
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
