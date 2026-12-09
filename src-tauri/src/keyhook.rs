//! RipCut keyboard input: an in-process WH_KEYBOARD_LL hook installed on a
//! dedicated message-pumping thread. The hook callback does nothing but
//! forward non-blocking messages (a slow callback gets the hook silently
//! dropped by Windows); keyboard-name lookups happen outside the hook in the
//! worker thread. keybd_event-injected keys (the e2e harness, our own paste
//! simulation) are visible — the armed/throttle logic prevents feedback loops.

use std::sync::mpsc;

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

#[cfg(target_os = "windows")]
pub fn install_forwards_to(out: &mpsc::Sender<KeyEvent>) {
    let tx = out.clone();
    unsafe {
        let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .expect("GetModuleHandleW failed");
        let hook: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(HOOKPROC), Some(instance.into()), 0)
            .map_err(|e| format!("SetWindowsHookExW failed: {:?}", e.err()))
            .expect("SetWindowsHookExW failed");
        let _ = hook;
        let mut message = MSG::default();
        while GetMessageW(&mut message, HWND::default(), 0, 0).as_bool() {}
    }
}
        }
    }
}
