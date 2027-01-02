//! Windows paste delivery: give the OS 100 ms to settle, then SendInput
//! the four-event Ctrl+V into whatever app holds focus. No focus capture
//! or restore: a captured foreground is exactly the stale-window rip that
//! mis-pasted dictation deliveries (the bezel's Hide step and the pill's
//! non-focusable surface both leave the user's app holding focus).
//! (Elevated targets still block input per UIPI — same limitation everywhere.)

/// Timestamped ground truth for the paste address, so a missed paste is
/// diagnosable from ripcut-debug.log.
fn fg_log(message: &str) {
    #[cfg(target_os = "windows")]
    crate::diag::env_log(message);
    #[cfg(not(target_os = "windows"))]
    let _ = message;
}

/// Sends the Ctrl+V chord to whatever window holds focus now — every
/// paste plan's address (bezel and dictation). No captured-foreground
/// restore: the bezel's Hide step and the pill's non-focusable surface
/// leave the user's app holding focus, and re-activating a remembered
/// window is the stale-window rip that mis-pasted deliveries.
pub fn send_ctrl_v() -> Result<(), String> {
    fg_log("paste address: current foreground (no captured-window restore)");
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
