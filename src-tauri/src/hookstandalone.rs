// Standalone WH_KEYBOARD_LL test, no Tauri — isolates whether the exact
// Rust hook code receives events at all in the interactive session.

#[cfg(target_os = "windows")]
mod win_impl {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, HC_ACTION, SetWindowsHookExW, HHOOK,
        KBDLLHOOKSTRUCT, KBDLLHOOKSTRUCT_FLAGS, MSG, WH_KEYBOARD_LL,
    };

    fn log_line(msg: &str) {
        use std::io::Write;
        if let Some(base) = std::env::var_os("APPDATA") {
            let dir = std::path::PathBuf::from(base).join("app.ripcut.desktop");
            let _ = std::fs::create_dir_all(&dir);
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("hook-rust.log"))
            {
                let _ = writeln!(f, "{}", msg);
            }
        }
    }

    unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code as u32 == HC_ACTION {
            let kb = *(lparam.0 as *const KBDLLHOOKSTRUCT);
            log_line(&format!("hook-rust: cb vk={:x} flags={:x}", kb.vkCode, kb.flags.0));
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    pub unsafe fn run() {
        use std::time::{Duration, Instant};
        log_line("hook-rust: starting");
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let hook: HHOOK = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(callback),
            windows::Win32::Foundation::HINSTANCE(hmod.0),
            0,
        )
        .unwrap_or_default();
        log_line("hook-rust: hook set");
        std::mem::forget(hook);

        let deadline = Instant::now() + Duration::from_secs(9);
        let mut message = MSG::default();
        let mut got = 0;
        loop {
            let r = GetMessageW(&mut message, HWND::default(), 0, 0);
            got += 1;
            if got <= 5 {
                log_line(&format!("hook-rust: pump #{} r={:?}", got, r));
            }
            if !r.as_bool() || Instant::now() > deadline {
                break;
            }
        }
        log_line(&format!("hook-rust: pump done, got={}", got));
    }
}

fn main() {
    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("hookstandalone: windows only");
        return;
    }
    #[cfg(target_os = "windows")]
    unsafe { win_impl::run() }
}
