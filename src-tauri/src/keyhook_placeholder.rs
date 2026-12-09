//! macOS keyhook: CGEventTap listening for keyboard events Requires
//! Accessibility permission (granted on the test Mac).

use std::sync::mpsc;

use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
use core_graphics::event::{
    CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    EventField,
};

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

/// Installs the event tap on a dedicated thread whose own run loop pumps the
/// tap's mach-port source (SkyLight delivers tap data to that run loop; it
/// must not run on the app's main/AppKit thread — a main-thread tap crashed
/// inside SkyLight processEventTapData on macOS 27.2.1).
pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    let (tx, rx) = mpsc::channel::<KeyEvent>();

    std::thread::spawn(move || {
        let event_tap = unsafe {
            CGEventTap::new(
                CGEventTapLocation::Session,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::ListenOnly,
                vec![
                    CGEventType::KeyDown,
                    CGEventType::KeyUp,
                    CGEventType::FlagsChanged,
                ],
                move |_proxy, event_type, event| {
                    let keycode = event
                        .get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                    let _ = tx.send(KeyEvent {
                        is_press: matches!(event_type, CGEventType::KeyDown),
                        vk: keycode as u32,
                    });
                    None
                },
            )
        }
        .map_err(|_| "CGEventTap::new failed (Accessibility permission?)".to_string())
        .expect("CGEventTap::new failed");

        let runloop_source = event_tap
            .mach_port
            .create_runloop_source(0)
            .expect("create_runloop_source failed");
        unsafe {
            CFRunLoop::get_current().add_source(&runloop_source, kCFRunLoopCommonModes);
        }
        event_tap.enable();

        CFRunLoop::run_current();
    });

    Ok(rx)
}

pub mod vk {
    pub const SHIFT_L: u32 = 0xA0;
    pub const SHIFT_R: u32 = 0xA1;
    pub const CTRL_L: u32 = 0xA2; // command maps here on mac
    pub const CTRL_R: u32 = 0xA3; // right command
    pub const ALT_L: u32 = 0xA4; // option
    pub const ALT_R: u32 = 0xA5; // right option
    pub const LWIN: u32 = 0x5B;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const ESC: u32 = 0x1B;
    pub const TAB: u32 = 0x09;
    pub const RETURN: u32 = 0x0D;
    pub const BACKSPACE: u32 = 0x08;
    pub const SPACE: u32 = 0x20;
    pub const A: u32 = 0x41;
    pub const Z: u32 = 0x5A;
    pub const N0: u32 = 0x30;
    pub const N9: u32 = 0x39;

    pub fn is_modifier(vk: u32) -> bool {
        matches!(vk, SHIFT_L | SHIFT_R | CTRL_L | CTRL_R | ALT_L | ALT_R | LWIN | 56 | 59)
    }

    pub fn digit(vk: u32) -> Option<u32> {
        if (N0..=N9).contains(&vk) {
            Some(vk - N0)
        } else {
            None
        }
    }

    pub fn post_chord(hotkey: &str) {
        use core_graphics::event::{CGEvent, CGEventTapLocation};
        use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

        fn hid_press(vk: u16, down: bool) {
            if let Ok(source) = CGEventSource::new(CGEventSourceStateID::CombinedSessionState) {
                if let Ok(e) = CGEvent::new_keyboard_event(source, vk, down) {
                    e.post(CGEventTapLocation::HID);
                }
            }
        }

        let translate = |part: &str| -> u16 {
            match part.to_lowercase().as_str() {
                "cmd" | "command" => 55,
                "ctrl" | "control" => 59,
                "alt" | "option" => 58,
                "shift" => 56,
                "space" => 49,
                "enter" | "return" => 36,
                "left" => 123,
                "right" => 124,
                other => {
                    if other.len() == 1 {
                        // ANSI map for letters/digits
                        match other.chars().next().unwrap_or(' ').to_lowercase().next().unwrap_or(' ') {
                            'a' => 0, 's' => 1, 'd' => 2, 'f' => 3, 'h' => 4, 'g' => 5,
                            'z' => 6, 'x' => 7, 'c' => 8, 'v' => 9, 'b' => 11, 'q' => 12,
                            'w' => 13, 'e' => 14, 'r' => 15, 'y' => 16, 't' => 17,
                            '1' => 18, '2' => 19, '3' => 20, '4' => 21, '6' => 22,
                            '5' => 23, '=' => 24, '9' => 25, '7' => 26, '-' => 27,
                            '8' => 28, '0' => 29, 'o' => 31, 'u' => 32, 'i' => 34,
                            'p' => 35, 'l' => 37, 'j' => 38, 'k' => 40, 'n' => 45,
                            'm' => 46,
                            _ => 0,
                        }
                    } else {
                        0
                    }
                }
            }
        };

        // modifiers down + main key down/up + modifiers up (atomic chord)
        let parts: Vec<String> = hotkey.split('+').map(|p| p.trim().to_lowercase()).collect();
        let letter = parts.last().map(|p| translate(p)).unwrap_or(0);

        for part in &parts[..parts.len().saturating_sub(1)] {
            hid_press(translate(part), true);
        }
        hid_press(letter, true);
        hid_press(letter, false);
        for part in &parts[..parts.len().saturating_sub(1)] {
            hid_press(translate(part), false);
        }
    }

    /// mac ANSI hardware keycode -> the simplified vk space (letters uppercase)
    pub fn mac_keycode_to_vk(code: u16) -> u32 {
        match code {
            53 => ESC,
            48 => TAB,
            36 => RETURN,
            51 => BACKSPACE,
            49 => SPACE,
            123 => LEFT,
            124 => RIGHT,
            125 => DOWN,
            126 => UP,
            115 => 0x24, // HOME
            119 => 0x23, // END
            56 | 60 => SHIFT_L,
            55 | 54 => CTRL_L,  // command L/R
            58 | 61 => ALT_L,   // option L/R
            59 => 0xA2,         // control left
            62 => 0xA3,         // control right
            _ => {
                // ANSI letter/digit map (partial: main keys)
                let table: [(u16, u32); 26] = [
                    (0, b'a' as u32), (1, b's' as u32), (2, b'd' as u32),
                    (3, b'f' as u32), (4, b'h' as u32), (5, b'g' as u32),
                    (6, b'z' as u32), (7, b'x' as u32), (8, b'c' as u32),
                    (9, 0x56), (11, b'b' as u32), (12, b'q' as u32),
                    (13, b'w' as u32), (14, b'e' as u32), (15, b'r' as u32),
                    (16, b'y' as u32), (17, b't' as u32), (31, b'o' as u32),
                    (32, b'u' as u32), (34, b'i' as u32), (35, b'p' as u32),
                    (37, b'l' as u32), (38, b'j' as u32), (40, b'k' as u32),
                    (45, b'n' as u32), (46, b'm' as u32),
                ];
                // uppercase → the worker treats A..=Z range generically
                table
                    .iter()
                    .find(|(c, _)| *c == code)
                    .map(|(_, vk)| ((*vk as u8) + b'A' - b'a') as u32)
                    .unwrap_or(0)
            }
        }
    }

    /// Holds the given modifiers down (no release). Pairs with release().
    pub fn holdpress(mods: &str) {
        use core_graphics::event::{CGEvent, CGEventTapLocation};
        for part in mods.split('+') {
            let code = match part.to_lowercase().as_str() {
                "cmd" | "command" => 55, "ctrl" | "control" => 59,
                "shift" => 56, other => {
                    if other == "alt" || other == "option" { 58 } else { continue }
                }
            };
            if let Ok(source) = core_graphics::event_source::CGEventSource::new(
                core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
            ) {
                if let Ok(e) = CGEvent::new_keyboard_event(source, code, true) {
                    e.post(CGEventTapLocation::HID);
                }
            }
        }
    }

    /// Releases the given modifiers.
    pub fn modup(mods: &str) {
        use core_graphics::event::{CGEvent, CGEventTapLocation};
        for part in mods.split('+') {
            let code = match part.to_lowercase().as_str() {
                "cmd" | "command" => 55, "ctrl" | "control" => 59,
                "shift" => 56, other => {
                    if other == "alt" || other == "option" { 58 } else { continue }
                }
            };
            if let Ok(source) = core_graphics::event_source::CGEventSource::new(
                core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
            ) {
                if let Ok(e) = CGEvent::new_keyboard_event(source, code, false) {
                    e.post(CGEventTapLocation::HID);
                }
            }
        }
    }

    /// Taps a single hardware keycode (no modifiers).
    pub fn tap_keycode(code: u16) {
        use core_graphics::event::{CGEvent, CGEventTapLocation};
        for down in [true, false] {
            if let Ok(source) = core_graphics::event_source::CGEventSource::new(
                core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
            ) {
                if let Ok(e) = CGEvent::new_keyboard_event(source, code, down) {
                    e.post(CGEventTapLocation::HID);
                }
            }
        }
    }
}

    /// Shows the macOS accessibility prompt ("RipCut would like to control
    /// this computer") if the app is not yet trusted. The user clicks
    /// Allow/Enable in System Settings; no manual list editing needed.
    pub fn accessibility_prompt() {
        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn AXIsProcessTrustedWithOptions(options: *const std::ffi::c_void) -> bool;
        }
        use core_foundation::base::TCFType;
        use core_foundation::boolean::CFBoolean;
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::string::CFString;

        let key = CFString::new("AXTrustedCheckOptionPrompt");
        let value = CFBoolean::true_value();
        let options = CFDictionary::from_CFType_pairs(&[(key, value)]);
        unsafe {
            let _ = AXIsProcessTrustedWithOptions(
                &options as *const _ as *const std::ffi::c_void,
            );
        }
    }
