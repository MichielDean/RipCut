//! Non-Windows placeholder: same interface as the Windows keyhook, no
//! actual hook (the Mac pass wires a CGEvent tap here).
pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

/// Installs the hook; on non-Windows platforms this returns a receiver
/// that stays closed (paste-history chord flow currently runs on Windows).
pub fn install() -> Result<std::sync::mpsc::Receiver<KeyEvent>, String> {
    let (_tx, rx) = std::sync::mpsc::channel::<KeyEvent>();
    Ok(rx)
}

pub mod vk {
    use super::KeyEvent;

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

    pub const SHIFT_L: u32 = 0;
    pub const SHIFT_R: u32 = 0;
    pub const CTRL_L: u32 = 0;
    pub const CTRL_R: u32 = 0;
    pub const ALT_L: u32 = 0;
    pub const ALT_R: u32 = 0;
    pub const LWIN: u32 = 0;

    pub fn is_modifier(vk: u32) -> bool {
        matches!(
            vk,
            0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5 | 0x5B | 0x5C
        )
    }

    /// Digit row A-Z virtual key to its digit, or None.
    pub fn digit(vk: u32) -> Option<u32> {
        if (N0..=N9).contains(&vk) {
            Some(vk - N0)
        } else {
            None
        }
    }

    /// A-Z virtual key to its letter (lowercase), or None.
    pub fn letter(vk: u32) -> Option<char> {
        if (A..=Z).contains(&vk) {
            Some((vk as u8 - b'A' + b'a') as char)
        } else {
            None
        }
    }

    // Silence unused warnings on platforms where KeyEvent is never produced.
    #[allow(dead_code)]
    pub fn _keep(event: KeyEvent) -> KeyEvent {
        event
    }
}
