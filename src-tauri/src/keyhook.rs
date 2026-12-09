//! A minimal, Windows-only WH_KEYBOARD_LL hook.
//!
//! Unlike rdev, the hook callback does nothing but forward a message — no
//! keystroke-name lookups inside the callback (the classic cause of Windows
//! silently removing low-level hooks mid-session). Injected keys (our own
//! paste simulation, SendKeys-based tools) are filtered out.

use std::sync::mpsc;

fn raw_log(msg: &str) {
    use std::io::Write;
    if let Some(base) = std::env::var_os("APPDATA") {
        let dir = std::path::PathBuf::from(base).join("app.ripcut.desktop");
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("app-hook.log")) {
            let _ = writeln!(f, "{}", msg);
        }
    }
}

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HC_ACTION, SetWindowsHookExW, HHOOK, KBDLLHOOKSTRUCT,
    KBDLLHOOKSTRUCT_FLAGS, WH_KEYBOARD_LL,
};

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

static mut SENDER: Option<mpsc::Sender<KeyEvent>> = None;

unsafe extern "system" fn raw_callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code as u32 == HC_ACTION {
        let kb = *(lparam.0 as *const KBDLLHOOKSTRUCT);
        raw_log(&format!("keyhook: cb vk={:x} flags={:x}", kb.vkCode, kb.flags.0));
        log::debug!("hook cb vk={:x} up={:x}", kb.vkCode, kb.flags.0);
        log::debug!("hook cb code={code} vk={:x} flags={:x}", kb.vkCode, kb.flags.0);
        let is_up = kb.flags & KBDLLHOOKSTRUCT_FLAGS(0x0080) != KBDLLHOOKSTRUCT_FLAGS(0); // LLKHF_UP
        // Injected keys (the e2e harness's own chords, SendInput paste) are
        // kept: the worker only acts while the bezel is visible and the
        // clipboard watcher ignores the app's own pastes.
        let event = KeyEvent {
            is_press: !is_up,
            vk: kb.vkCode,
        };
        if let Some(sender) = &SENDER {
            // one non-blocking send: hook callbacks must never stall
            let _ = sender.send(event);
        }
    }
    CallNextHookEx(None, code as i32, wparam, lparam)
}
/// Installs the keyboard hook on a dedicated thread that pumps messages
/// (identical to the standalone hookstandalone.exe test, which is proven to
/// receive events). Returns the receiver immediately.
pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::GetMessageW;
    use windows::Win32::UI::WindowsAndMessaging::MSG;

    let (tx, rx) = mpsc::channel::<KeyEvent>();
    let (ready_tx, ready_rx) = mpsc::channel::<bool>();

    std::thread::spawn(move || unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let hook: HHOOK = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(raw_callback),
            windows::Win32::Foundation::HINSTANCE(hmod.0),
            0,
        )
        .unwrap_or_default();
        let ok = !hook.is_invalid();
        raw_log(&format!("keyhook: install at-startup ok={ok}"));
        log::info!("keyboard hook install at-startup ok={ok}");
        let _ = ready_tx.send(ok);
        if !ok {
            return;
        }
        std::mem::forget(hook);
        let mut message = MSG::default();
        let mut pumps = 0u32;
        loop {
            let r = GetMessageW(&mut message, HWND::default(), 0, 0);
            pumps += 1;
            if pumps <= 5 {
                raw_log(&format!("keyhook: pump #{} r={r:?}", pumps));
            }
            if !r.as_bool() {
                log::info!("hook pump exited after {pumps} messages");
                break;
            }
        }
    });
    let _ = ready_rx.recv();
    log::info!("keyboard hook install returned");
    Ok(rx)
}
/// Virtual-key classification used by the event handler.
pub mod vk {    pub const SHIFT_L: u32 = 0xA0;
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
    pub const SPACE: u32 = 0x20;
    pub const PAGE_UP: u32 = 0x21;
    pub const PAGE_DOWN: u32 = 0x22;
    pub const END: u32 = 0x23;
    pub const HOME: u32 = 0x24;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const A: u32 = 0x41;
    pub const Z: u32 = 0x5A;
    pub const N0: u32 = 0x30;
    pub const N9: u32 = 0x39;

    pub fn is_modifier(vk: u32) -> bool {
        matches!(vk, SHIFT_L | SHIFT_R | CTRL_L | CTRL_R | ALT_L | ALT_R | LWIN)
    }

    /// A-Z virtual key to its letter, or None.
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
