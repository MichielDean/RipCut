//! Windows paste delivery, following the mature clipboard managers:
//! capture the foreground window when the bezel opens, restore it on paste,
//! give the OS 100 ms to settle, then SendInput the four-event Ctrl+V.
//! (Elevated targets still block input per UIPI — same limitation everywhere.)

use std::sync::atomic::{AtomicUsize, Ordering};

static LAST_FOREGROUND: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn foreground_pid() -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid
    }
}

/// Timestamped ground truth for capture and restore, so a missed paste is
/// diagnosable from ripcut-debug.log.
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

/// Sends the Ctrl+V chord to whatever window holds focus now. This is
/// the dictation delivery's paste address: the pill never takes focus, so
/// the app focused when the take's transcript is ready is the take's own
/// target — restoring the bezel's captured foreground instead rips focus
/// to a stale window and the transcript lands in the wrong app.
pub fn send_ctrl_v() -> Result<(), String> {
    fg_log("dictation paste address: current foreground (no captured-window restore)");
    // Let the OS settle the clipboard write before the chord, the same
    // grace the restore path gives.
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_chord()
}

/// Sends the four-event Ctrl+V chord (neutralizing a still-held Shift).
fn send_chord() -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL,
    };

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
    // Ctrl+Shift+V, which most paste bindings reject. Release Shift for
    // the chord and restore it after, so the user's held modifier state
    // survives the paste. GetAsyncKeyState, not GetKeyboardState: the
    // bridge thread has no message loop, so the per-thread key-state
    // table GetKeyboardState reads is stale across threads.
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
            "SendInput delivered {sent}/{expected} events; input may be blocked (UIPI)"
        ))
    } else {
        Ok(())
    }
}

/// Restores the bezel-captured foreground (the bezel hid itself, so focus
/// may sit on the overlay) and sends the chord there — the bezel plan's
/// paste address.
pub fn restore_and_send_ctrl_v() -> Result<(), String> {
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

    let sent = send_chord();
    fg_log(&format!("paste chord done: restored={restored}"));
    sent
}
