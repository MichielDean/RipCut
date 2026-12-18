//! Windows paste delivery, following the mature clipboard managers:
//! capture the foreground window when the bezel opens, restore it on paste,
//! give the OS 100 ms to settle, then SendInput the four-event Ctrl+V.
//! (Elevated targets still block input per UIPI — same limitation everywhere.)

use std::sync::atomic::{AtomicUsize, Ordering};

static LAST_FOREGROUND: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn foreground_pid() -> u32 {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid
    }
}

/// Timestamped ground truth for capture and restore, so a missed paste is
/// diagnosable from the artifact alone (ripcut-debug.log).
fn fg_log(message: &str) {
    #[cfg(target_os = "windows")]
    crate::diag::env_log(message);
    #[cfg(not(target_os = "windows"))]
    let _ = message;
}

pub fn capture_foreground() {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe {
        let fg = GetForegroundWindow();
        LAST_FOREGROUND.store(fg.0 as usize, Ordering::SeqCst);
        fg_log(&format!(
            "bezel capture foreground: hwnd={:#x} fg_pid={}",
            fg.0 as usize,
            foreground_pid()
        ));
    }
}

pub fn restore_and_send_ctrl_v() -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY, VK_CONTROL,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, IsWindow, SetForegroundWindow,
    };

    let raw = LAST_FOREGROUND.load(Ordering::SeqCst);
    let restored = if raw == 0 {
        String::from("no-captured-window")
    } else {
        let hwnd = windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void);
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() {
                fg_log(&format!(
                    "restore: captured={:#x} fg_before_pid={} fg_before={:#x}",
                    raw,
                    foreground_pid(),
                    GetForegroundWindow().0 as usize
                ));
                let _ = SetForegroundWindow(hwnd);
                String::from("focus-restored")
            } else {
                String::from("captured-gone")
            }
        }
    };

    // Let the OS settle the focus before the chord, like ClipVault/Handy do.
    std::thread::sleep(std::time::Duration::from_millis(100));

    let make_key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let events = [
        make_key(VK_CONTROL, false),
        make_key(VIRTUAL_KEY(0x56), false), // VK_V
        make_key(VIRTUAL_KEY(0x56), true),
        make_key(VK_CONTROL, true),
    ];
    let sent: u32 = unsafe { SendInput(&events, std::mem::size_of::<INPUT>() as i32) };
    if sent != events.len() as u32 {
        Err(format!(
            "SendInput delivered {sent}/4 events ({}); input may be blocked (UIPI)",
            restored
        ))
    } else {
        Ok(())
    }
}
