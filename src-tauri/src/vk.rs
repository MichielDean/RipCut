//! Virtual-key codes shared by the hook adapters on every platform (the
//! simplified vk space the mac hook maps ANSI hardware keycodes into).
//! The key-router adapter (`executor::key_from_vk`) reads these on all
//! platforms.

pub const SHIFT_L: u32 = 0xA0;
pub const SHIFT_R: u32 = 0xA1;
pub const CTRL_L: u32 = 0xA2;
pub const CTRL_R: u32 = 0xA3;
pub const ALT_L: u32 = 0xA4;
pub const ALT_R: u32 = 0xA5;
pub const LWIN: u32 = 0x5B;
pub const ESC: u32 = 0x1B;
pub const TAB: u32 = 0x09;
pub const RETURN: u32 = 0x0D;
pub const BACKSPACE: u32 = 0x08;
pub const DELETE: u32 = 0x2E;
pub const SPACE: u32 = 0x20;
pub const LEFT: u32 = 0x25;
pub const UP: u32 = 0x26;
pub const RIGHT: u32 = 0x27;
pub const DOWN: u32 = 0x28;
pub const A: u32 = 0x41;
pub const Z: u32 = 0x5A;
pub const N0: u32 = 0x30;
pub const N9: u32 = 0x39;

/// A-Z virtual key to its letter, or None.
pub fn letter(vk: u32) -> Option<char> {
    if (A..=Z).contains(&vk) {
        Some((vk as u8 - b'A' + b'a') as char)
    } else {
        None
    }
}

/// Digit vk (0x30-0x39) to its digit, or None.
pub fn digit(vk: u32) -> Option<u32> {
    if (N0..=N9).contains(&vk) {
        Some(vk - N0)
    } else {
        None
    }
}
