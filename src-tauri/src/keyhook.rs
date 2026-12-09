//! RipCut keyboard input: a helper daemon owns the WH_KEYBOARD_LL hook and
//! streams (is_press, vk) events to this process over 127.0.0.1:45721.
//!
//! Why a separate process: LL-hook callbacks are delivered only to the
//! message queue of the installing thread, and inside the Tauri app process
//! that queue never receives them (verified against a tauri-free standalone
//! build that receive events reliably). The daemon binary is the proven
//! form; this module brokers the connection and re-launches the daemon.

use std::sync::mpsc;

#[cfg(target_os = "windows")]
pub const DAEMON_PORT: u16 = 45721;
#[cfg(target_os = "windows")]
pub const DAEMON_PROC: &str = "hookdaemon.exe";

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

#[cfg(target_os = "windows")]
pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    let (tx, rx) = mpsc::channel::<KeyEvent>();

    // A/B mode: RIPCT_INAPP_HOOK=1 runs the identical WH_KEYBOARD_LL hook
    // in-process (same pattern as hookdaemon, no TCP). If its event stream
    // survives a full e2e run, the daemon is unnecessary — simplicity wins.
    if std::env::var("RIPCT_INAPP_HOOK").as_deref() == Ok("1") {
        std::thread::spawn(move || {
            inapp::run(Box::new(move |is_press, vk| {
                if let Some(base) = std::env::var_os("APPDATA") {
                    use std::io::Write;
                    let dir = std::path::PathBuf::from(base).join("app.ripcut.desktop");
                    let _ = std::fs::create_dir_all(&dir);
                    if let Ok(mut f) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(dir.join("ripcut-debug.log"))
                    {
                        let _ = writeln!(f, "inapp event: press={is_press} vk={vk:#06x}");
                    }
                }
                let _ = tx.send(KeyEvent { is_press, vk });
            }));
        });
        return Ok(rx);
    }

    // The broker binds 127.0.0.1:45721 and streams daemon events into the
    // app channel. It never returns: accept-loop for the app's lifetime.
    std::thread::spawn(move || {
        for _ in 0..20 {
            match std::net::TcpListener::bind(("127.0.0.1", DAEMON_PORT)) {
                Ok(listener) => {
                    for stream in listener.incoming().flatten() {
                        log::info!("hook broker accepted a daemon connection");
                        let tx = tx.clone();
                        std::thread::spawn(move || {
                            use std::io::{BufRead, BufReader};
                            let reader = BufReader::new(stream);
                            for line in reader.lines().map_while(Result::ok) {
                                let mut parts = line.split_whitespace();
                                let is_press = parts.next() == Some("1");
                                if let Some(vk) = parts.next().and_then(|v| v.parse::<u32>().ok()) {
                                    let _ = tx.send(KeyEvent { is_press, vk });
                                }
                            }
                        });
                    }
                    return;
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(300)),
            }
        }
        log::error!("hook broker could not bind 127.0.0.1:{DAEMON_PORT}");
    });

    // (Re)launch the hook daemon: leftovers first, then a fresh one from the
    // executable's own directory.
    let exe_path = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(DAEMON_PROC).to_string_lossy().into_owned()));
    if let Some(path) = exe_path {
        if std::path::Path::new(&path).exists() {
            let _ = std::process::Command::new("taskkill").args(["/F", "/IM", DAEMON_PROC]).output();
            std::thread::sleep(std::time::Duration::from_millis(200));
            match std::process::Command::new(&path).spawn() {
                Ok(child) => {
                    std::mem::forget(child);
                    log::info!("hook daemon launched: {path}");
                }
                Err(e) => {
                    log::error!("hook daemon launch failed: {e}");
                    return Err(format!("hook daemon launch failed: {e}"));
                }
            }
        } else {
            return Err(format!("hook daemon missing: {path}"));
        }
    }
    Ok(rx)
}

#[cfg(not(target_os = "windows"))]
pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    let (_tx, rx) = mpsc::channel::<KeyEvent>();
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

// In-app variant for the A/B test: identical hook+pump, but events are
// forwarded through a channel inside THIS process instead of over TCP.
// Enabled via RIPCT_INAPP_HOOK=1 (see keyhook::install).
#[cfg(target_os = "windows")]
pub mod inapp {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, HC_ACTION, SetWindowsHookExW, HHOOK,
        KBDLLHOOKSTRUCT, KBDLLHOOKSTRUCT_FLAGS, MSG, WH_KEYBOARD_LL,
    };

    pub struct Sender {
        pub callback: std::sync::Mutex<Option<Box<dyn Fn(bool, u32) + Send>>>,
    }

    static CB: std::sync::OnceLock<std::sync::Arc<Sender>> = std::sync::OnceLock::new();

    unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code as u32 == HC_ACTION {
            let kb = *(lparam.0 as *const KBDLLHOOKSTRUCT);
            if let Some(sender) = CB.get() {
                let is_press = (kb.flags & KBDLLHOOKSTRUCT_FLAGS(0x0080)) == KBDLLHOOKSTRUCT_FLAGS(0);
                if let Some(cb) = sender.callback.lock().unwrap().as_ref() {
                    cb(is_press, kb.vkCode);
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    /// Installs the hook in-process; forwards (is_press, vk) via `forward`.
    /// Blocks forever on the calling thread (GetMessage pump).
    pub fn run(forward: Box<dyn Fn(bool, u32) + Send + 'static>) {
        unsafe {
            let sender = std::sync::Arc::new(Sender {
                callback: std::sync::Mutex::new(Some(Box::new(forward))),
            });
            CB.set(sender).ok();
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let hook: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), windows::Win32::Foundation::HINSTANCE(instance.0), 0)
                .expect("SetWindowsHookExW failed");
            let _ = hook;
            let mut message = MSG::default();
            while GetMessageW(&mut message, HWND::default(), 0, 0).as_bool() {}
        }
    }
}
