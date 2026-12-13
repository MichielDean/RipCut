//! macOS keyhook: CGEventTap listening for keyboard events Requires
//! Accessibility permission (granted on the test Mac).

use std::sync::mpsc;

use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
use core_graphics::event::{
    CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType, EventField,
};

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

/// Shows the macOS Accessibility prompt ("RipCut would like to control
/// this computer") if not yet trusted; TCC then lists the app.
pub fn accessibility_prompt() {
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::string::CFString;

    let key = CFString::new("AXTrustedCheckOptionPrompt");
    let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
    unsafe {
        let _ = AXIsProcessTrustedWithOptions(&options as *const _ as *const std::ffi::c_void);
    }
}

/// Writes a line to the tap diagnostic file. SSH sessions have no console
/// and release builds log nothing per-event, so this file is the only event
/// ground truth on the test Mac.
pub fn tap_diag(line: &str) {
    use std::io::Write;
    let dir = std::env::var_os("HOME")
        .map(|h| std::path::PathBuf::from(h).join("app.ripcut.desktop"))
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
    std::fs::create_dir_all(&dir).ok();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("ripcut-tap.log"))
    {
        let _ = writeln!(
            f,
            "[{}] {}",
            chrono::Local::now().format("%H:%M:%S%.3f"),
            line
        );
    }
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const std::ffi::c_void) -> bool;
}

/// Installs the event tap on a dedicated thread whose own run loop pumps the
/// tap's mach-port source (SkyLight delivers tap data to that run loop; it
/// must not run on the app's main/AppKit thread — a main-thread tap crashed
/// inside SkyLight processEventTapData on macOS 27.2.1).
pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    let (tx, rx) = mpsc::channel::<KeyEvent>();

    // Untrusted processes get taps that silently receive nothing. The
    // prompt itself is raised from the Tauri setup (AppKit must be alive
    // first — an early call crashes inside HIServices/objc).
    let trusted = unsafe { AXIsProcessTrusted() };
    tap_diag(&format!("startup: trusted={trusted}"));

    std::thread::spawn(move || {
        let event_tap = match unsafe {
            CGEventTap::new(
                // kCGHIDEventTap sees the raw stream including synthetic HID
                // posts; a session tap never received them (measured via
                // ripcut-tap.log over SSH on macOS 27.2.1).
                CGEventTapLocation::HID,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::ListenOnly,
                vec![
                    CGEventType::KeyDown,
                    CGEventType::KeyUp,
                    CGEventType::FlagsChanged,
                ],
                move |_proxy, event_type, event| {
                    let keycode = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                    tap_diag(&format!("tap recv: {event_type:?} kc={keycode}"));
                    let _ = tx.send(KeyEvent {
                        is_press: matches!(event_type, CGEventType::KeyDown),
                        vk: keycode as u32,
                    });
                    None
                },
            )
        } {
            Ok(tap) => tap,
            Err(_) => {
                tap_diag("tap create failed (Accessiblity permission?)");
                panic!("CGEventTap::new failed");
            }
        };

        let runloop_source = event_tap
            .mach_port
            .create_runloop_source(0)
            .expect("create_runloop_source failed");
        unsafe {
            CFRunLoop::get_current().add_source(&runloop_source, kCFRunLoopCommonModes);
        }
        event_tap.enable();
        tap_diag("tap enabled");

        CFRunLoop::run_current();
    });

    Ok(rx)
}

pub(crate) use crate::vk;
