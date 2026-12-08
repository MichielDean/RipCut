//! Windows paste delivery, following the mature clipboard managers:
//! capture the foreground window when the bezel opens, restore it on paste,
//! give the OS 100 ms to settle, then SendInput the four-event Ctrl+V.
//! (Elevated targets still block input per UIPI — same limitation everywhere.)

use std::sync::atomic::{AtomicUsize, Ordering};

static LAST_FOREGROUND: AtomicUsize = AtomicUsize::new(0);

pub fn capture_foreground() {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe {
        LAST_FOREGROUND.store(
            GetForegroundWindow().0 as usize,
            Ordering::SeqCst,
        );
    }
}

pub fn restore_and_send_ctrl_v() -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VK_CONTROL, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, SetForegroundWindow};

    let raw = LAST_FOREGROUND.load(Ordering::SeqCst);
    let restored = if raw == 0 {
        String::from("no-captured-window")
    } else {
        let hwnd = windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void);
        unsafe {
            if IsWindow(hwnd).as_bool() {
                SetForegroundWindow(hwnd);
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
                dwFlags: if up { KEYBD_EVENT_FLAGS(0x0002) } else { KEYBD_EVENT_FLAGS(0) },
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
    let sent = unsafe {
        SendInput(
            &events,
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent != events.len().try_into().unwrap() {
        Err(format!(
            "SendInput delivered {sent}/4 events ({}); input may be blocked (UIPI)",
            restored
        ))
    } else {
        Ok(())
    }
}
