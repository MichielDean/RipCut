//! macOS keyhook: CGEventTap listening for keyboard events. Requires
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

/// Installs the event tap and pumps the run loop on a detached thread.
/// Forwards keydown/keyup/flags-changed events to the receiver.
pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    let (tx, rx) = mpsc::channel::<KeyEvent>();

    let event_tap = CGEventTap::new(
        CGEventTapLocation::Session,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::ListenOnly,
        vec![
            CGEventType::KeyDown,
            CGEventType::KeyUp,
            CGEventType::FlagsChanged,
        ],
        move |_proxy, event_type, event| {
            let keycode =
                event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
            let _ = tx.send(KeyEvent {
                is_press: matches!(event_type, CGEventType::KeyDown),
                vk: keycode as u32,
            });
            None
        },
    )
    .map_err(|_| "CGEventTap::new failed (Accessibility permission?)".to_string())?;

    let runloop_source = event_tap
        .mach_port
        .create_runloop_source(0)
        .map_err(|_| "create_runloop_source failed".to_string())?;
    unsafe {
        CFRunLoop::get_current().add_source(&runloop_source, kCFRunLoopCommonModes);
    }
    event_tap.enable();

    std::thread::spawn(move || {
        CFRunLoop::run_current();
    });

    Ok(rx)
}

#[allow(unused)]
fn _unused_compile_note() {}

/// Virtual-key classification. Mac hardware keycodes are translated into the
/// same simplified space the Windows worker uses, so chord logic is shared.
/// Command maps onto the ctrl slot (the mac chord uses Cmd, not Ctrl).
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

    /// Posts a chord via CGEventPost (HID tap): mods + key press/release.
    /// Requires the app binary to have Accessibility permission.
    /// Posts a chord via CGEventPost (HID tap): the configured chord pressed
    /// and released as real key events. Requires the app binary to have
    /// Accessibility permission.
    pub fn post_chord(hotkey: &str) {
        use core_graphics::event::{CGEvent, CGEventTapLocation};
        use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
            .map_err(|_| "CGEventSource::new failed")?;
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
                    if other.len() == 1 && other.to_lowercase().as_str() != "left" {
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

        // press modifiers + main key, then release (atomic chord)
        let mods_down: Vec<bool> = Vec::new();
        let _ = mods_down;
        let parts: Vec<String> = hotkey.split('+').map(|p| p.trim().to_lowercase()).collect();
        let codes: Vec<u16> = parts.iter().map(|p| translate(p)).collect();
        let letter = codes.last().copied().unwrap_or(0);

        // modifiers down
        for (i, part) in parts.iter().enumerate() {
            if i + 1 < parts.len() {
                let vk = translate(part);
                if let Ok(e) = core_graphics::event::CGEvent::new_keyboard_event(
                    &source, vk, true,
                ) {
                    e.post(core_graphics::event::CGEventTapLocation::HID);
                }
            }
        }
        // main key down+up
        if let Ok(e) = core_graphics::event::CGEvent::new_keyboard_event(
            &source, letter, true,
        ) {
            e.post(core_graphics::event::CGEventTapLocation::HID);
        }
        if let Ok(e) = core_graphics::event::CGEvent::new_keyboard_event(
            &source, letter, false,
        ) {
            e.post(core_graphics::event::CGEventTapLocation::HID);
        }
        // modifiers up
        for (i, part) in parts.iter().enumerate() {
            if i + 1 < parts.len() {
                let vk = translate(part);
                if let Ok(e) = core_graphics::event::CGEvent::new_keyboard_event(
                    &source, vk, false,
                ) {
                    e.post(core_graphics::event::CGEventTapLocation::HID);
                }
            }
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
            0x61..=0x67 | 0x69..=0x6F | 0x6A..=0x6B | 0x40 | 0x4F | 0x50 | 0x5A => 0, // F-keys
            _ => {
                // ANSI letter/digit map (partial: main keys)
                let table: [(u16, u32); 27] = [
                    (0, b'a' as u32), (1, b's' as u32), (2, b'd' as u32),
                    (3, b'f' as u32), (4, b'h' as u32), (5, b'g' as u32),
                    (6, b'z' as u32), (7, b'x' as u32), (8, b'c' as u32),
                    (9, 0x56), (11, b'b' as u32), (12, b'q' as u32),
                    (13, b'w' as u32), (14, b'e' as u32), (15, b'r' as u32),
                    (16, b'y' as u32), (17, b't' as u32), (31, b'o' as u32),
                    (32, b'u' as u32), (34, b'i' as u32), (35, b'p' as u32),
                    (37, b'l' as u32), (38, b'j' as u32), (40, b'k' as u32),
                    (45, b'n' as u32), (46, b'm' as u32), (48, 48),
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
        if let Ok(source) = core_graphics::event_source::CGEventSource::new(
            core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
        ) {
            if let Ok(e) = CGEvent::new_keyboard_event(source, code, true) {
                e.post(CGEventTapLocation::HID);
            }
            if let Ok(e) = CGEvent::new_keyboard_event(source, code, false) {
                e.post(CGEventTapLocation::HID);
            }
        }
    }
