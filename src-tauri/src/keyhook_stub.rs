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

pub(crate) use crate::vk;
