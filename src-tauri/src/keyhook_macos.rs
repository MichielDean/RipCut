//! macOS keyhook: a CGEventTap listens for keyboard events; requires
//! Accessibility permission.

use std::sync::mpsc;

use crate::diag::tap_log as tap_diag;

use core_foundation::runloop::{CFRunLoop, kCFRunLoopCommonModes};
use core_graphics::event::{
    CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

/// Trust query without prompting. Prompting lives in System Settings
/// panes (see axpanel.rs): the former AXIsProcessTrustedWithOptions prompt

/// was removed because it was passed a pointer to the core-foundation
/// CFDictionary wrapper struct instead of the CFDictionaryRef, and
/// HIServices reading that as an objc object segfaults in class
/// realization (macOS 26/27 crash reports).
pub unsafe fn ax_is_process_trusted_raw() -> bool {
    unsafe { AXIsProcessTrusted() }
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
}

// macOS kVK ANSI keycode → the shared Windows-vk space (vk.rs). Covers the
// keys the router grammar consumes: modifiers (FlagsChanged events carry
// the modifier keycodes), letters, digits, and the named command keys.
// Unknown codes map to 0, which matches no key and is dropped downstream.
fn ansi_to_vkey(kc: u32, flags_changed: bool) -> u32 {
    if flags_changed {
        return match kc {
            54 | 55 => vk::CTRL_L,  // left/right command → the chord modifier
            56 | 60 => vk::SHIFT_L, // left/right shift
            58 | 61 => vk::ALT_L,   // option
            59 | 62 => vk::CTRL_L,  // control
            _ => 0,
        };
    }
    // Letters arrive in keyboard-layout order (kVK_ANSI), one code each.
    let letter = match kc {
        0 => Some('A'),
        1 => Some('S'),
        2 => Some('D'),
        3 => Some('F'),
        4 => Some('H'),
        5 => Some('G'),
        6 => Some('Z'),
        7 => Some('X'),
        8 => Some('C'),
        9 => Some('V'),
        11 => Some('B'),
        12 => Some('Q'),
        13 => Some('W'),
        14 => Some('E'),
        15 => Some('R'),
        16 => Some('Y'),
        17 => Some('T'),
        31 => Some('O'),
        32 => Some('U'),
        33 => Some('['),
        34 => Some('I'),
        35 => Some('P'),
        37 => Some('L'),
        38 => Some('J'),
        40 => Some('K'),
        45 => Some('N'),
        46 => Some('M'),
        _ => None,
    };
    if let Some(c) = letter {
        // Only plain letters map to the letter vk space; punctuation keeps
        // its own identity below.
        return if c.is_ascii_uppercase() { c as u32 } else { 0 };
    }
    match kc {
        18 => b'1' as u32,
        19 => b'2' as u32,
        20 => b'3' as u32,
        21 => b'4' as u32,
        22 => b'6' as u32,
        23 => b'5' as u32,
        25 => b'9' as u32,
        26 => b'7' as u32,
        28 => b'8' as u32,
        29 => b'0' as u32, // digits (keyboard-order kVK_ANSI codes)
        36 => vk::RETURN,
        48 => vk::TAB,
        49 => vk::SPACE,
        51 => vk::BACKSPACE,
        53 => vk::ESC,
        117 => vk::DELETE,
        123 => vk::LEFT,
        124 => vk::RIGHT,
        125 => vk::DOWN,
        126 => vk::UP,
        _ => 0,
    }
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
                // posts; a session tap never receives them.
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
                    // No file I/O here: the tap is a ListenOnly tap, and
                    // macOS auto-disables taps whose callback slows the
                    // event stream — a slowed tap goes silent, it never
                    // errors. The translated event is logged by the
                    // router worker (dispatch_key) instead.
                    let vk = ansi_to_vkey(
                        keycode as u32,
                        matches!(event_type, CGEventType::FlagsChanged),
                    );
                    let _ = tx.send(KeyEvent {
                        is_press: matches!(event_type, CGEventType::KeyDown),
                        vk,
                    });
                    // Keep: pass the event through to later consumers
                    // (same semantics as the 0.24 Option<CGEvent>::None).
                    CallbackResult::Keep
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
            .mach_port()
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

/// Raises the native Input Monitoring prompt via a session-location tap.
/// Measured on macOS 26/27: creating a session tap makes tccd evaluate
/// kTCCServiceListenEvent for the calling app, which both raises the
/// system prompt and (on the versions that do) inserts the row the Input
/// Monitoring pane lists. The functional HID tap is created without a
/// grant and never prompts, so on a fresh macOS 27.2 install the app
/// captures keys but stays unlisted in the pane — this probe closes that.
/// The callback discards events: the HID tap owns capture, so a session
/// tap must never double-dispatch into the router.
pub fn probe_listen_event_registration() {
    if unsafe { CGPreflightListenEventAccess() } {
        return;
    }
    std::thread::spawn(move || {
        let tap = match CGEventTap::new(
            CGEventTapLocation::Session,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::ListenOnly,
            vec![
                CGEventType::KeyDown,
                CGEventType::KeyUp,
                CGEventType::FlagsChanged,
            ],
            |_proxy, _event_type, _event| CallbackResult::Keep,
        ) {
            Ok(tap) => tap,
            Err(_) => {
                tap_diag("session tap probe: create failed");
                return;
            }
        };
        let runloop_source = tap
            .mach_port()
            .create_runloop_source(0)
            .expect("create_runloop_source failed");
        unsafe {
            CFRunLoop::get_current().add_source(&runloop_source, kCFRunLoopCommonModes);
        }
        tap.enable();
        tap_diag("session tap probe: created (raises the Input Monitoring prompt)");
        CFRunLoop::run_current();
    });
}
