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
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL,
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

    // A still-held Shift must not ride along: targets paste on Ctrl+V
    // alone, and with the chord's Shift down the target receives
    // Ctrl+Shift+V, which most paste bindings reject — measured in the
    // mirror target's event log (phase-1 paste state=Control-only lands;
    // state=Control+Shift is received and ignored). Release Shift for the
    // chord and restore it after, so the user's held modifier state
    // survives the paste. GetAsyncKeyState, not GetKeyboardState: the
    // bridge thread has no message loop, so the per-thread key-state
    // table GetKeyboardState reads is stale (run 50255603054: it reported
    // shift up while the target recorded ShiftMask on every event).
    let shift_held = unsafe { (GetAsyncKeyState(0x10) as u16) & 0x8000 != 0 };
    fg_log(&format!(
        "paste chord: shift_held={shift_held} (neutralized={shift_held})"
    ));
    let mut events = Vec::with_capacity(if shift_held { 6 } else { 4 });
    if shift_held {
        events.push(make_key(VIRTUAL_KEY(0x10), true)); // VK_SHIFT up
    }
    events.push(make_key(VK_CONTROL, false));
    events.push(make_key(VIRTUAL_KEY(0x56), false)); // VK_V
    events.push(make_key(VIRTUAL_KEY(0x56), true));
    events.push(make_key(VK_CONTROL, true));
    if shift_held {
        events.push(make_key(VIRTUAL_KEY(0x10), false)); // restore Shift
    }
    let sent: u32 = unsafe { SendInput(&events, std::mem::size_of::<INPUT>() as i32) };
    let expected = events.len() as u32;
    if sent != expected {
        Err(format!(
            "SendInput delivered {sent}/{expected} events ({}); input may be blocked (UIPI)",
            restored
        ))
    } else {
        Ok(())
    }
}
fn probe() {
    let y = 2;
}
