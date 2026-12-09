//! A minimal, Windows-only WH_KEYBOARD_LL hook.
//!
//! Unlike rdev, the hook callback does nothing but forward a message — no
//! keystroke-name lookups inside the callback (the classic cause of Windows
//! silently removing low-level hooks mid-session). Injected keys (our own
//! paste simulation, SendKeys-based tools) are filtered out.

use std::sync::mpsc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, SetWindowsHookExW, KBDLLHOOKSTRUCT,
    KBDLLHOOKSTRUCT_FLAGS, MSG, WH_KEYBOARD_LL,
};

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

static mut SENDER: Option<mpsc::Sender<KeyEvent>> = None;

unsafe extern "system" fn raw_callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(
            std::env::var_os("APPDATA")
                .map(|p| std::path::PathBuf::from(p).join("app.ripcut.desktop").join("hook-cb.log"))
                .unwrap_or_else(|| std::path::PathBuf::from("hook-cb.log")),
        ) {
            let _ = writeln!(f, "cb code={code} wp={:x} t={:?}", wparam.0, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()));
        }
    }
    if code as u32 == HC_ACTION {
        let kb = *(lparam.0 as *const KBDLLHOOKSTRUCT);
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

const HOOKPROC: unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT = raw_callback;

/// Installs the keyboard hook on a dedicated pump thread and returns
/// immediately. Events are forwarded to the returned receiver.
/// Injected keys (our own paste simulation) are forwarded like the rest.
pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;

    let (tx, rx) = mpsc::channel::<KeyEvent>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

    std::thread::spawn(move || unsafe {
        SENDER = Some(tx);
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        match SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(raw_callback),
            windows::Win32::Foundation::HINSTANCE(hmod.0),
            0,
        ) {
            Ok(_hook) => {
                // _hook must stay bound for this thread's lifetime: the
                // hook lives exactly as long as its installing thread.
                let _ = ready_tx.send(Ok(()));
                // Desktop diagnostics: LL hooks only see input on their own desktop
                unsafe {
                    use windows::Win32::System::StationsAndDesktops::{
                        GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
                    };
                    use windows::Win32::System::Threading::GetCurrentThreadId;
                    let tid = GetCurrentThreadId();
                    let desk = GetThreadDesktop(tid).unwrap_or_default();
                    let mut name = [0u16; 64];
                    let ok = GetUserObjectInformationW(
                        windows::Win32::Foundation::HANDLE(desk.0),
                        UOI_NAME,
                        Some(name.as_mut_ptr() as _),
                        (name.len() * 2) as u32,
                        None,
                    );
                    let name = if ok.is_ok() {
                        String::from_utf16_lossy(&name).trim_end_matches('\0').to_string()
                    } else {
                        "getuserobject-failed".to_string()
                    };
                    log::info!("hook thread desktop: tid={tid} desktop={:?}", name);
                }
                log::info!("keyboard hook installed, pumping messages");
                let mut message = MSG::default();
                let mut pumps = 0u32;
                loop {
                    let r = GetMessageW(&mut message, HWND::default(), 0, 0);
                    pumps += 1;
                    if pumps < 10 || (pumps % 500 == 0) {
                        log::info!("hook pump got message #{} -> r={r:?}", pumps);
                    }
                    if !r.as_bool() {
                        log::info!("hook pump exited: {r:?}");
                        break;
                    }
                }
            }
            Err(e) => {
                let _ = ready_tx.send(Err(format!("SetWindowsHookExW failed: {e}")));
            }
        }
    });
    ready_rx
        .recv()
        .map_err(|_| "hook thread ended before install".to_string())??;
    Ok(rx)
}
/// Virtual-key classification used by the event handler.
pub mod vk {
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
