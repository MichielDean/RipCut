// RipCut keyboard hook daemon. A helper process that owns the
// WH_KEYBOARD_LL hook and streams events to the app over 127.0.0.1:45721.
//
// Why a separate process: low-level hook callbacks are only delivered to
// the message queue of the thread that installed the hook, and inside the
// Tauri app process that queue never receives them (mechanism verified with
// a tauri-free standalone build). This binary is the proven form: install
// + GetMessageW pump, exactly like hookstandalone.exe.

#[cfg(target_os = "windows")]
mod win_impl {
    use std::io::Write;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, HC_ACTION, SetWindowsHookExW, HHOOK,
        KBDLLHOOKSTRUCT, KBDLLHOOKSTRUCT_FLAGS, MSG, WH_KEYBOARD_LL,
    };

    pub const PORT: u16 = 45721;

    pub struct Sender {
        pub stream: std::sync::Mutex<Option<std::net::TcpStream>>,
    }

    impl Sender {
        fn send(&self, line: &[u8]) {
            let mut guard = self.stream.lock().unwrap();
            if let Some(s) = guard.as_mut() {
                if s.write_all(line).is_err() {
                    *guard = None;
                }
            }
        }
    }

    static SENDER_CB: std::sync::OnceLock<std::sync::Arc<Sender>> = std::sync::OnceLock::new();

    unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code as u32 == HC_ACTION {
            let kb = *(lparam.0 as *const KBDLLHOOKSTRUCT);
            if let Some(sender) = SENDER_CB.get() {
                let is_press = (kb.flags & KBDLLHOOKSTRUCT_FLAGS(0x0080)) == KBDLLHOOKSTRUCT_FLAGS(0);
                let mut line = Vec::with_capacity(10);
                line.push(if is_press { b'1' } else { b'0' });
                line.push(b' ');
                line.extend_from_slice(kb.vkCode.to_string().as_bytes());
                line.push(b'\n');
                sender.send(&line);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    fn tcp_log(msg: &str) {
        if let Some(base) = std::env::var_os("APPDATA") {
            let dir = std::path::PathBuf::from(base).join("app.ripcut.desktop");
            let _ = std::fs::create_dir_all(&dir);
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("hook-daemon.log"))
            {
                let _ = writeln!(f, "{}", msg);
            }
        }
    }

    pub fn run() {
        let sender = std::sync::Arc::new(Sender {
            stream: std::sync::Mutex::new(None),
        });
        let _ = SENDER_CB.set(sender.clone());
        // keep trying to reconnect forever, so a restarting app picks us up
        let reconnect = sender.clone();
        std::thread::spawn(move || loop {
            match std::net::TcpStream::connect(("127.0.0.1", PORT)) {
                Ok(s) => {
                    *reconnect.stream.lock().unwrap() = Some(s);
                    tcp_log("hook-daemon: connected");
                    loop {
                        if reconnect.stream.lock().unwrap().is_none() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                    tcp_log("hook-daemon: disconnected");
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
            }
        });

        unsafe {
            let hmod = GetModuleHandleW(None).unwrap_or_default();
            let hook: HHOOK = SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(callback),
                windows::Win32::Foundation::HINSTANCE(hmod.0),
                0,
            )
            .unwrap_or_default();
            tcp_log(&format!("hook-daemon: hook set={}", !hook.is_invalid()));
            if hook.is_invalid() {
                return;
            }
            std::mem::forget(hook);
            let mut message = MSG::default();
            loop {
                if !GetMessageW(&mut message, HWND::default(), 0, 0).as_bool() {
                    break;
                }
            }
            tcp_log("hook-daemon: pump done");
        }
    }
}

fn main() {
    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("hook-daemon: windows only");
        return;
    }
    #[cfg(target_os = "windows")]
    win_impl::run();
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
            let instance =
                GetModuleHandleW(None).expect("GetModuleHandleW failed");
            let hook: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), Some(instance.into()), 0)
                .expect("SetWindowsHookExW failed");
            let _ = hook;
            let mut message = MSG::default();
            while GetMessageW(&mut message, HWND::default(), 0, 0).as_bool() {}
        }
    }
}
