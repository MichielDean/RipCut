//! macOS keyhook: CGEventTap listening for keyboard events Requires
//! Accessibility permission (granted on the test Mac).

use std::sync::mpsc;

use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
use core_graphics::event::{
    CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType, EventField,
};

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}

/// Shows the macOS Accessibility prompt ("RipCut would like to control
/// this computer") if not yet trusted; TCC then lists the app.
pub fn accessibility_prompt() {
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::string::CFString;

    let key = CFString::new("AXTrustedCheckOptionPrompt");
    let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
    unsafe {
        let _ = AXIsProcessTrustedWithOptions(&options as *const _ as *const std::ffi::c_void);
    }
}

/// Writes a line to the tap diagnostic file. SSH sessions have no console
/// and release builds log nothing per-event, so this file is the only event
/// ground truth on the test Mac.
pub fn tap_diag(line: &str) {
    use std::io::Write;
    let dir = std::env::var_os("HOME")
        .map(|h| std::path::PathBuf::from(h).join("app.ripcut.desktop"))
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
    std::fs::create_dir_all(&dir).ok();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("ripcut-tap.log"))
    {
        let _ = writeln!(
            f,
            "[{}] {}",
            chrono::Local::now().format("%H:%M:%S%.3f"),
            line
        );
    }
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const std::ffi::c_void) -> bool;
}

/// Installs the event tap on a dedicated thread whose own run loop pumps the
/// tap's mach-port source (SkyLight delivers tap data to that run loop; it
/// must not run on the app's main/AppKit thread — a main-thread tap crashed
/// inside SkyLight processEventTapData on macOS 27.2.1).
pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    let (tx, rx) = mpsc::channel::<KeyEvent>();

    // Untrusted processes get taps that silently receive nothing. The
    // prompt itself is raised from the Tauri setup (AppKit must be alive
    // first — an early call crashes inside HIServices/objc).
    let trusted = unsafe { AXIsProcessTrusted() };
    tap_diag(&format!("startup: trusted={trusted}"));

    std::thread::spawn(move || {
        let event_tap = match unsafe {
            CGEventTap::new(
                // kCGHIDEventTap sees the raw stream including synthetic HID
                // posts; a session tap never received them (measured via
                // ripcut-tap.log over SSH on macOS 27.2.1).
                CGEventTapLocation::HID,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::ListenOnly,
                vec![
                    CGEventType::KeyDown,
                    CGEventType::KeyUp,
                    CGEventType::FlagsChanged,
                ],
                move |_proxy, event_type, event| {
                    let keycode = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                    tap_diag(&format!("tap recv: {event_type:?} kc={keycode}"));
                    let _ = tx.send(KeyEvent {
                        is_press: matches!(event_type, CGEventType::KeyDown),
                        vk: keycode as u32,
                    });
                    None
                },
            )
        } {
            Ok(tap) => tap,
            Err(_) => {
                tap_diag("tap create failed (Accessiblity permission?)");
                panic!("CGEventTap::new failed");
            }
        };

        let runloop_source = event_tap
            .mach_port
            .create_runloop_source(0)
            .expect("create_runloop_source failed");
        unsafe {
            CFRunLoop::get_current().add_source(&runloop_source, kCFRunLoopCommonModes);
        }
        event_tap.enable();
        tap_diag("tap enabled");

        CFRunLoop::run_current();
    });

    Ok(rx)
}

pub mod vk {
    pub const SHIFT_L: u32 = 0xA0;
    pub const SHIFT_R: u32 = 0xA1;
    pub const CTRL_L: u32 = 0xA2; // command maps here on mac
    pub const CTRL_R: u32 = 0xA3; // right command
    pub const ALT_L: u32 = 0xA4; // option
    pub const ALT_R: u32 = 0xA5; // right option
    pub const LWIN: u32 = 0x5B;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const ESC: u32 = 0x1B;
    pub const TAB: u32 = 0x09;
    pub const RETURN: u32 = 0x0D;
    pub const BACKSPACE: u32 = 0x08;
    pub const SPACE: u32 = 0x20;
    pub const A: u32 = 0x41;
    pub const Z: u32 = 0x5A;
    pub const N0: u32 = 0x30;
    pub const N9: u32 = 0x39;

    pub fn is_modifier(vk: u32) -> bool {
        matches!(
            vk,
            SHIFT_L | SHIFT_R | CTRL_L | CTRL_R | ALT_L | ALT_R | LWIN | 56 | 59
        )
    }

    pub fn digit(vk: u32) -> Option<u32> {
        if (N0..=N9).contains(&vk) {
            Some(vk - N0)
        } else {
            None
        }
    }

    /// A-Z virtual key to its letter, or None. Parity with the windows and
    /// linux vk modules: the key-router adapter calls this on every platform.
    pub fn letter(vk: u32) -> Option<char> {
        if (A..=Z).contains(&vk) {
            Some((vk as u8 - b'A' + b'a') as char)
        } else {
            None
        }
    }

    /// "ctrl"/"cmd"/"shift"/"alt" and ANSI letter/digit names -> hardware keycode
    fn translate(part: &str) -> u16 {
        match part.trim().to_lowercase().as_str() {
            "cmd" | "command" => 55,
            "ctrl" | "control" => 59,
            "alt" | "option" => 58,
            "shift" => 56,
            "space" => 49,
            "enter" | "return" => 36,
            "left" => 123,
            "right" => 124,
            other => {
                if other.len() == 1 {
                    // ANSI map for letters/digits
                    match other
                        .chars()
                        .next()
                        .unwrap_or(' ')
                        .to_lowercase()
                        .next()
                        .unwrap_or(' ')
                    {
                        'a' => 0,
                        's' => 1,
                        'd' => 2,
                        'f' => 3,
                        'h' => 4,
                        'g' => 5,
                        'z' => 6,
                        'x' => 7,
                        'c' => 8,
                        'v' => 9,
                        'b' => 11,
                        'q' => 12,
                        'w' => 13,
                        'e' => 14,
                        'r' => 15,
                        'y' => 16,
                        't' => 17,
                        '1' => 18,
                        '2' => 19,
                        '3' => 20,
                        '4' => 21,
                        '6' => 22,
                        '5' => 23,
                        '=' => 24,
                        '9' => 25,
                        '7' => 26,
                        '-' => 27,
                        '8' => 28,
                        '0' => 29,
                        'o' => 31,
                        'u' => 32,
                        'i' => 34,
                        'p' => 35,
                        'l' => 37,
                        'j' => 38,
                        'k' => 40,
                        'n' => 45,
                        'm' => 46,
                        _ => 0,
                    }
                } else {
                    other.parse::<i64>().map(|n| n as u16).unwrap_or(0)
                }
            }
        }
    }

    pub fn post_chord(hotkey: &str) {
        // modifiers down (cumulative flags) + main key down/up + modifiers
        // up in reverse order, each event carrying the right flag mask
        let parts: Vec<String> = hotkey.split('+').map(|p| p.trim().to_lowercase()).collect();
        let (mods_parts, last) = parts.split_at(parts.len().saturating_sub(1));
        let held = press_mods(&mods_parts.join("+"), 0);
        if let Some(main) = last.last() {
            let code = translate(main);
            if let Ok(source) = core_graphics::event_source::CGEventSource::new(
                core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
            ) {
                post_event(&source, code, true, held);
                post_event(&source, code, false, held);
            }
        }
        // release in reverse order (shift first then ctrl mirrors the
        // windows harness release order)
        let mut rev: Vec<String> = mods_parts
            .iter()
            .rev()
            .map(|p| p.trim().to_lowercase())
            .collect();
        if !rev.is_empty() {
            modup(&rev.join("+"));
        }
    }

    /// mac ANSI hardware keycode -> the simplified vk space (letters uppercase)
    pub fn mac_keycode_to_vk(code: u16) -> u32 {
        match code {
            53 => ESC,
            48 => TAB,
            36 => RETURN,
            51 => BACKSPACE,
            49 => SPACE,
            123 => LEFT,
            124 => RIGHT,
            125 => DOWN,
            126 => UP,
            115 => 0x24, // HOME
            119 => 0x23, // END
            56 | 60 => SHIFT_L,
            55 | 54 => CTRL_L, // command L/R
            58 | 61 => ALT_L,  // option L/R
            59 => 0xA2,        // control left
            62 => 0xA3,        // control right
            _ => {
                // ANSI letter/digit map (partial: main keys)
                let table: [(u16, u32); 26] = [
                    (0, b'a' as u32),
                    (1, b's' as u32),
                    (2, b'd' as u32),
                    (3, b'f' as u32),
                    (4, b'h' as u32),
                    (5, b'g' as u32),
                    (6, b'z' as u32),
                    (7, b'x' as u32),
                    (8, b'c' as u32),
                    (9, 0x56),
                    (11, b'b' as u32),
                    (12, b'q' as u32),
                    (13, b'w' as u32),
                    (14, b'e' as u32),
                    (15, b'r' as u32),
                    (16, b'y' as u32),
                    (17, b't' as u32),
                    (31, b'o' as u32),
                    (32, b'u' as u32),
                    (34, b'i' as u32),
                    (35, b'p' as u32),
                    (37, b'l' as u32),
                    (38, b'j' as u32),
                    (40, b'k' as u32),
                    (45, b'n' as u32),
                    (46, b'm' as u32),
                ];
                // uppercase → the worker treats A..=Z range generically
                table
                    .iter()
                    .find(|(c, _)| *c == code)
                    .map(|(_, vk)| ((*vk as u8) + b'A' - b'a') as u32)
                    .unwrap_or(0)
            }
        }
    }

    // kCGEventFlagMask constants (synthetic events must carry the modifier
    // flags explicitly — with no flags the Carbon global-shortcut layer sees
    // a plain keydown and registered hotkeys never match).
    const FLAG_CMD: u64 = 1 << 20;
    const FLAG_CTRL: u64 = 1 << 18;
    const FLAG_ALT: u64 = 1 << 19;
    const FLAG_SHIFT: u64 = 1 << 17;

    fn flag_of(code: u16) -> u64 {
        match code {
            54 | 55 => FLAG_CMD,
            56 | 60 => FLAG_SHIFT,
            58 | 61 => FLAG_ALT,
            59 | 62 => FLAG_CTRL,
            _ => 0,
        }
    }

    fn post_event(
        source: &core_graphics::event_source::CGEventSource,
        keycode: u16,
        down: bool,
        flags: u64,
    ) {
        use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
        // Posting at the HID level does not traverse the app's session tap
        // (measured: tap recv count stayed at zero); the session tap only
        // sees events entering at its own level.
        let loc = if std::env::var("RIPCT_E2E_HIDPOST").ok().as_deref() == Some("1") {
            CGEventTapLocation::HID
        } else {
            CGEventTapLocation::Session
        };
        if let Ok(e) = CGEvent::new_keyboard_event(source.clone(), keycode, down) {
            e.set_flags(CGEventFlags::from_bits_retain(flags));
            e.post(loc);
            super::tap_diag(&format!(
                "e2e post({loc:?}): kc={keycode} down={down} flags={flags:#x}"
            ));
        }
    }

    /// Modifiers that are currently down (for cumulative flag masks).
    fn mods_mask(mods: &str) -> u64 {
        mods.split('+')
            .filter_map(|p| match p.trim().to_lowercase().as_str() {
                "cmd" | "command" => Some(FLAG_CMD),
                "ctrl" | "control" => Some(FLAG_CTRL),
                "shift" => Some(FLAG_SHIFT),
                "alt" | "option" => Some(FLAG_ALT),
                _ => None,
            })
            .fold(0u64, |acc, f| acc | f)
    }

    fn press_mods(mods: &str, already_held: u64) -> u64 {
        // press modifiers one at a time, flags cumulative with `already_held`
        let mut held = already_held;
        if let Ok(source) = core_graphics::event_source::CGEventSource::new(
            core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
        ) {
            for part in mods.split('+') {
                let name = part.trim().to_lowercase();
                let code: u16 = match name.as_str() {
                    "cmd" | "command" => 55,
                    "ctrl" | "control" => 59,
                    "shift" => 56,
                    "alt" | "option" => 58,
                    _ => continue,
                };
                held |= flag_of(code);
                post_event(&source, code, true, held);
            }
        }
        held
    }

    /// Releases the given modifiers in order; the worker fires chord-release
    /// on the ctrl/cmd keyup, so the harness controls the release order.
    pub fn modup(mods: &str) {
        use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
        let loc = if std::env::var("RIPCT_E2E_HIDPOST").ok().as_deref() == Some("1") {
            CGEventTapLocation::HID
        } else {
            CGEventTapLocation::Session
        };
        let mut released = 0u64;
        if let Ok(source) = core_graphics::event_source::CGEventSource::new(
            core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
        ) {
            for part in mods.split('+') {
                let name = part.trim().to_lowercase();
                let code: u16 = match name.as_str() {
                    "cmd" | "command" => 55,
                    "ctrl" | "control" => 59,
                    "shift" => 56,
                    "alt" | "option" => 58,
                    _ => continue,
                };
                released |= flag_of(code);
                let e = CGEvent::new_keyboard_event(source.clone(), code, false)
                    .expect("modifier keyup event");
                e.set_flags(core_graphics::event::CGEventFlags::from_bits_retain(
                    (FLAG_SHIFT | FLAG_CTRL | FLAG_ALT | FLAG_CMD) & !released,
                ));
                e.post(loc);
            }
        }
    }

    /// Holds the given modifiers down (no release). Pairs with release().
    pub fn holdpress(mods: &str) {
        press_mods(mods, 0);
    }

    /// Taps a single keycode. Accepts "123" (no modifiers) or
    /// "Ctrl+Shift+123" (mods named first, key last) so the key event
    /// carries the correct flag mask for hotkey matching.
    pub fn tap_key_in(spec: &str) {
        let parts: Vec<&str> = spec.split('+').collect();
        if parts.is_empty() {
            return;
        }
        // last part is the keycode; earlier parts are modifier names
        let n = parts.len();
        let (mods_slc, key_str) = (&parts[..n - 1], parts[n - 1]);
        let mods = mods_slc
            .iter()
            .filter(|m| !m.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("+");
        let code: u16 = key_str
            .trim()
            .parse::<i64>()
            .unwrap_or(-1)
            .try_into()
            .unwrap_or(0);
        tap_keycode_with_flags(code, mods_mask(&mods));
    }

    fn tap_keycode_with_flags(code: u16, flags: u64) {
        if let Ok(source) = core_graphics::event_source::CGEventSource::new(
            core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
        ) {
            post_event(&source, code, true, flags);
            post_event(&source, code, false, flags);
        }
    }

    /// Taps a single hardware keycode (no modifiers).
    pub fn tap_keycode(code: u16) {
        tap_keycode_with_flags(code, 0);
    }
}
