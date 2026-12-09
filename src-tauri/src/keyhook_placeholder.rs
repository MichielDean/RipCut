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

/// Installs the event tap and runs the current run loop on a detached thread.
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
                is_press: event_type == CGEventType::KeyDown,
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
    CFRunLoop::get_current().add_source(&runloop_source, kCFRunLoopCommonModes);
    event_tap.enable();

    std::thread::spawn(move || {
        CFRunLoop::run_current();
    });

    Ok(rx)
}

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

    pub fn is_modifier(vk: u32) -> bool {
        matches!(vk, SHIFT_L | SHIFT_R | CTRL_L | CTRL_R | ALT_L | ALT_R | LWIN | 56 | 59)
    }

    pub const A: u32 = 0x41;
    pub const Z: u32 = 0x5A;
    pub const N0: u32 = 0x30;
    pub const N9: u32 = 0x39;

    pub fn digit(vk: u32) -> Option<u32> {
        if (N0..=N9).contains(&vk) {
            Some(vk - N0)
        } else {
            None
        }
    }

    /// Translate a mac hardware keycode into the simplified vk space.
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
            55 | 54 => CMD_AS_CTRL, // command L/R
            58 | 61 => 0xA4,        // option L/R -> alt slot
            59 => 0xA2,             // control left
            62 => 0xA3,             // control right
            0..=54 => {
                let ansi: [(u16, char)] = [
                    (0, 'a'), (1, 's'), (2, 'd'), (3, 'f'), (4, 'h'), (5, 'g'),
                    (6, 'z'), (7, 'x'), (8, 'c'), (9, 'v'), (11, 'b'), (12, 'q'),
                    (13, 'w'), (14, 'e'), (15, 'r'), (16, 'y'), (17, 't'),
                    (31, 'o'), (32, 'u'), (34, 'i'), (35, 'p'), (37, 'l'),
                    (38, 'j'), (40, 'k'), (45, 'n'), (46, 'm'),
                ];
                if let Some((_, ch)) = ansi.iter().find(|(c, _)| *c == code) {
                    ((*ch as u8) + b'A' - b'a') as u32
                } else {
                    0
                }
            }
            _ => 0,
        }
    }
}
