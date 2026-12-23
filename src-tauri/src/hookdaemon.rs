// RipCut keyboard hook daemon. A helper process that owns the
// WH_KEYBOARD_LL hook and streams events to the app over 127.0.0.1:45721.
//
// Why a separate process: low-level hook callbacks are only delivered to
// the message queue of the thread that installed the hook, and inside the
// Tauri app process that queue never receives them (mechanism verified with
// a tauri-free standalone build). This binary is the proven form: install
// + GetMessageW pump, exactly like hookstandalone.exe.

#[path = "diag.rs"]
#[allow(unused)]
mod diag;

#[cfg(target_os = "windows")]
mod win_impl {
    use std::io::Write;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, SetWindowsHookExW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT,
        KBDLLHOOKSTRUCT_FLAGS, MSG, WH_KEYBOARD_LL,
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
        unsafe {
            if code as u32 == HC_ACTION {
                let kb = *(lparam.0 as *const KBDLLHOOKSTRUCT);
                if let Some(sender) = SENDER_CB.get() {
                    let is_press =
                        (kb.flags & KBDLLHOOKSTRUCT_FLAGS(0x0080)) == KBDLLHOOKSTRUCT_FLAGS(0);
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
    }

    fn tcp_log(msg: &str) {
        if let Some(dir) = crate::diag::env_dir() {
            let _ = std::fs::create_dir_all(&dir);
            crate::diag::append(
                &dir,
                "hook-daemon.log",
                &format!(
                    "{} {}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() % 100000)
                        .unwrap_or(0),
                    msg
                ),
            );
        }
    }

    pub fn run() {
        let sender = std::sync::Arc::new(Sender {
            stream: std::sync::Mutex::new(None),
        });
        let _ = SENDER_CB.set(sender.clone());
        tcp_log(&format!("hook-daemon: started pid={}", std::process::id()));
        // keep trying to reconnect; if no app connection can be established
        // for 3s straight, exit so a stale (hooked) daemon does not linger
        let reconnect = sender.clone();
        std::thread::spawn(move || {
            let mut disconnected_since: Option<std::time::Instant> = None;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if reconnect.stream.lock().unwrap().is_some() {
                    disconnected_since = None;
                    continue;
                }
                let since = *disconnected_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() > std::time::Duration::from_secs(3) {
                    tcp_log(&format!(
                        "hook-daemon: exiting, no app connection pid={}",
                        std::process::id()
                    ));
                    std::process::exit(0);
                }
                if let Ok(s) = std::net::TcpStream::connect(("127.0.0.1", PORT)) {
                    s.set_nodelay(true).ok();
                    *reconnect.stream.lock().unwrap() = Some(s);
                    tcp_log(&format!(
                        "hook-daemon: connected pid={}",
                        std::process::id()
                    ));
                }
            }
        });

        unsafe {
            let hmod = GetModuleHandleW(None).unwrap_or_default();
            let hook: HHOOK = SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(callback),
                Some(windows::Win32::Foundation::HINSTANCE(hmod.0)),
                0,
            )
            .unwrap_or_default();
            tcp_log(&format!("hook-daemon: hook set={}", !hook.is_invalid()));
            if hook.is_invalid() {
                return;
            }
            // HHOOK is a Copy handle in windows 0.62+; the handle must outlive
            // this function, simply drop it here without freeing anything.
            let _ = hook;
            let mut message = MSG::default();
            loop {
                if !GetMessageW(&mut message, None, 0, 0).as_bool() {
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
    }
    #[cfg(target_os = "windows")]
    win_impl::run();
}

// Non-windows stub so the lib target compiles everywhere.
#[cfg(not(target_os = "windows"))]
pub mod inapp {
    pub fn run(_forward: Box<dyn Fn(bool, u32) + Send + 'static>) {}
}
