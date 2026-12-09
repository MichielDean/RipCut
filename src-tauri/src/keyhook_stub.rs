//! Linux stub for the keyboard hook interface: the paste-history chord flow
//! currently runs on Windows and macOS. The selftest is hook-independent.

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

pub fn install() -> Result<std::sync::mpsc::Receiver<KeyEvent>, String> {
    let (_tx, rx) = std::sync::mpsc::channel::<KeyEvent>();
    Ok(rx)
}

pub fn install_forwards_to(out: &std::sync::mpsc::Sender<KeyEvent>) {
    let _ = out; // no hook on Linux: the chord flow runs on Windows/macOS
}

pub mod vk {
    pub const SHIFT_L: u32 = 0xA0;
    pub const SHIFT_R: u32 = 0xA1;
    pub const CTRL_L: u32 = 0xA2;
    pub const CTRL_R: u32 = 0xA3;
    pub const LWIN: u32 = 0x5B;
    pub const ESC: u32 = 0x1B;
    pub const TAB: u32 = 0x09;
    pub const RETURN: u32 = 0x0D;
    pub const BACKSPACE: u32 = 0x08;
    pub const SPACE: u32 = 0x20;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const A: u32 = 0x41;
    pub const Z: u32 = 0x5A;
    pub const N0: u32 = 0x30;
    pub const N9: u32 = 0x39;

    pub fn is_modifier(vk: u32) -> bool {
        matches!(vk, SHIFT_L | SHIFT_R | CTRL_L | CTRL_R | LWIN)
    }

    pub fn letter(vk: u32) -> Option<char> {
        if (A..=Z).contains(&vk) {
            Some((vk as u8 - b'A' + b'a') as char)
        } else {
            None
        }
    }

    pub fn digit(vk: u32) -> Option<u32> {
        if (N0..=N9).contains(&vk) {
            Some(vk - N0)
        } else {
            None
        }
    }
}
