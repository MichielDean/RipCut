// mirror-target — the e2e paste target used by the unified test harness on
// all three OSes: a real, focusable text window that mirrors its text buffer
// to disk (E2E_TARGET_OUT) on every change plus a 300ms tick, so paste
// assertions read externally observable state instead of app APIs.
//
// It is an instrument, never the app and never installed: build.yml compiles
// it next to RipCut and only the e2e artifact stream carries it; installers
// build separately from the bundle/ paths.
//
// The buffer starts as "start" (parity with the per-OS targets it replaces)
// and is mirrored before window creation, so harness readiness is
// independent of runner window-server cold start.
//
// Editing model matches what the drivers type:
//   - ReceivedImeText inserts at the end (caret is always the end)
//   - Cmd/Ctrl+A selects all; Backspace clears a selection, else pops a char
//   - Cmd/Ctrl+V inserts the pasteboard text (the paste keystroke path)
//   - Cmd/Ctrl+C writes the buffer back to the pasteboard (linux round-trip)
//   - Enter/NumpadEnter insert a newline
// Chord-held letters/digits the drivers inject also arrive here (the OS
// delivers every key to the focused app — the same thing a user's document
// accumulates), which is exactly what the harness's ends-with readbacks
// tolerate.
use arboard::Clipboard;
use std::time::{Duration, Instant};
use tao::event::{ElementState, Event, StartCause, WindowEvent};
use tao::keyboard::ModifiersState;
use tao::event_loop::{ControlFlow, EventLoop};
use tao::keyboard::KeyCode;
use tao::window::WindowBuilder;

// ── macOS frontmost keeper ────────────────────────────────────────────
// (runner images re-activate Terminal every few hundred ms; NSApp-level
// activation is the part tao's set_focus cannot reach)
#[cfg(target_os = "macos")]
fn activate_app() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        if !app.isActive() {
            // deprecated but the only form that takes focus from a CI
            // runner session: zero-arg activate() is silently ignored for
            // background apps, and without the app being active its
            // windows never receive keyboard delivery (three CI runs)
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn activate_app() {}

// macOS: gate on the app's own isActive (swift-keeper parity: the tao
// Focused event never settles on runner images, and set_focus inside a
// perpetual !focused loop would hammer activateIgnoringOtherApps every
// 300ms and drown the app's bezel show); other platforms: tao focus.
#[cfg(target_os = "macos")]
fn should_reassert(target_focused: bool) -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWorkspace};
    let mtm = match MainThreadMarker::new() {
        Some(mtm) => mtm,
        None => return !target_focused,
    };
    // yield to the app's bezel: while a RipCut window is frontmost, the
    // bezel owns the keys and reactivating the target would steal them
    let front = NSWorkspace::sharedWorkspace().frontmostApplication();
    if let Some(front) = front {
        let name = front.localizedName().map(|n| n.to_string()).unwrap_or_default();
        if name.contains("RipCut") {
            return false;
        }
    }
    !NSApplication::sharedApplication(mtm).isActive()
}
#[cfg(not(target_os = "macos"))]
fn should_reassert(target_focused: bool) -> bool {
    !target_focused
}

struct Target {
    text: String,
    selected: bool,
    focused: bool,
    modifiers: ModifiersState,
    out_path: String,
    ctrl_path: Option<String>,
    keep_front: bool,
    clipboard: Option<Clipboard>,
    last_pasted: String,
    // armed by the KeyV chord handler; the 300ms tick consumes it with a
    // non-blocking clipboard check so the event loop never stalls.
    // One-shot reads inserted the previous clipboard generation (the
    // keystroke races the app's clipboard write); insert when the
    // clipboard CHANGES from the arm-time snapshot (temporal, so
    // repeated identical pastes still insert) or at deadline.
    paste_armed_at: Option<Instant>,
    paste_clip_at_arm: String,
    mirror_error_logged: bool,
}

impl Target {
    // the 300ms tick doubles as the control-file pump: on CI's Xvfb/tao
    // stack no KeyboardInput ever reaches the window (text arrives only
    // through ReceivedImeText), so the adapter's F2 reset is dead there —
    // a 'clear' sentinel in E2E_TARGET_CTRL is the delivery-proof reset
    fn pump_ctrl(&mut self) {
        let Some(p) = &self.ctrl_path else { return };
        let Ok(body) = std::fs::read_to_string(p) else { return };
        let want = body.trim().eq_ignore_ascii_case("clear");
        let _ = std::fs::remove_file(p);
        if want && !(self.text.is_empty() && !self.selected) {
            self.clear_all();
            self.mirror();
            eprintln!("mirror-target: ctrl clear applied");
        }
    }
    fn mirror(&mut self) {
        if let Err(e) = std::fs::write(&self.out_path, self.text.as_bytes()) {
            if !self.mirror_error_logged {
                self.mirror_error_logged = true;
                eprintln!("mirror-target: mirror write failed: {e}");
            }
        }
    }
    fn clear_all(&mut self) {
        eprintln!("mirror-target: clear-all (was {:?}", self.text);
        self.text.clear();
        self.selected = false;
    }
    fn insert(&mut self, s: &str) {
        if self.selected {
            self.text.clear();
            self.selected = false;
        }
        self.text.push_str(s);
        eprintln!("mirror-target: insert {:?} -> {:?}", s, self.text);
    }
    fn clear_or_pop(&mut self) {
        if self.selected {
            self.text.clear();
            self.selected = false;
        } else {
            self.text.pop();
        }
    }
    // KeyV arms the paste; the tick resolves it (see paste_armed_at).
    fn arm_paste(&mut self) {
        eprintln!("mirror-target: arm, clip={:?}", self.clipboard.as_mut().and_then(|cb| cb.get_text().ok()));
        self.paste_armed_at = Some(Instant::now());
        self.paste_clip_at_arm = self
            .clipboard
            .as_mut()
            .and_then(|cb| cb.get_text().ok())
            .unwrap_or_default();
    }
    // Non-blocking paste resolution on the 300ms tick: one-shot reads
    // inserted the PREVIOUS clipboard generation (the keystroke races the
    // app's clipboard write). Insert when the clipboard CHANGES from the
    // arm-time snapshot (temporal: repeated identical pastes still
    // insert), or whatever is current at the deadline.
    fn pump_paste(&mut self) {
        if self.paste_armed_at.is_none() {
            return;
        }
        let expired = self.paste_armed_at.unwrap().elapsed() > Duration::from_millis(2500);
        let Some(s) = self.clipboard.as_mut().and_then(|cb| cb.get_text().ok()) else {
            if expired {
                self.paste_armed_at = None;
            }
            return;
        };
        eprintln!("mirror-target: pump tick clip={:?}", s);
        if !s.is_empty() && s != self.paste_clip_at_arm {
            self.last_pasted = s.clone();
            self.insert(&s);
            self.paste_armed_at = None;
            return;
        }
        if expired {
            self.last_pasted = s.clone();
            self.insert(&s);
            self.paste_armed_at = None;
        }
    }
    fn copy(&mut self) {
        if let Some(cb) = self.clipboard.as_mut() {
            let _ = cb.set_text(self.text.clone());
        }
    }
    fn chord(&self) -> bool {
        self.modifiers.control_key() || self.modifiers.super_key()
    }
}

fn main() {
    let out_path = match std::env::var("E2E_TARGET_OUT") {
        Ok(p) if !p.is_empty() => p,
        _ => {
            eprintln!("mirror-target: E2E_TARGET_OUT is required");
            std::process::exit(2);
        }
    };
    let ctrl_path = std::env::var("E2E_TARGET_CTRL").ok().filter(|p| !p.is_empty());
    // readiness observable: mirror the startup buffer before any window
    // work, mirroring the Tk target's startup-mirror contract
    let mut target = Target {
        text: "start".to_string(),
        selected: false,
        focused: false,
        modifiers: ModifiersState::empty(),
        out_path,
        ctrl_path,
        keep_front: (std::env::var("E2E_TARGET_FRONTMOST").unwrap_or_default()) == "keep",
        clipboard: Clipboard::new().ok(),
        last_pasted: String::new(),
        paste_armed_at: None,
        paste_clip_at_arm: String::new(),
        mirror_error_logged: false,
    };
    target.mirror();
    eprintln!("mirror-target: started, startup buffer mirrored");

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("RipCutTarget")
        .with_inner_size(tao::dpi::LogicalSize::new(420.0, 220.0))
        .build(&event_loop)
        .expect("mirror-target: window creation");
    eprintln!("mirror-target: window created");
    // make the window key NOW: tao does not focus on creation, and a
    // non-key window swallows the harness's synthetic keystrokes even
    // while the process is frontmost (System Events sets the process)
    window.set_focus();
    #[cfg(target_os = "macos")]
    activate_app();
    let mut next_ping = Instant::now() + Duration::from_millis(300);

    event_loop.run(move |event, _, control_flow| match event {
        Event::NewEvents(StartCause::ResumeTimeReached { .. })
        | Event::NewEvents(StartCause::Init) => {
            if target.keep_front && should_reassert(target.focused) {
                window.set_focus();
                activate_app();
            }
            if event_time_to_ping(&mut next_ping) {
                target.pump_ctrl();
                target.pump_paste();
                target.mirror();
            }
            *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(300));
        }
        Event::MainEventsCleared => {
            *control_flow = ControlFlow::WaitUntil(next_ping);
        }
        Event::WindowEvent { event, .. } => match event {
            WindowEvent::CloseRequested => *control_flow = ControlFlow::Exit,
            WindowEvent::Focused(f) => {
                target.focused = f;
            }
            WindowEvent::ModifiersChanged(m) => {
                target.modifiers = m;
            }
            WindowEvent::ReceivedImeText(s) => {
                eprintln!("mirror-target: ime {:?}", s);
                if !target.chord() {
                    target.insert(&s);
                    target.mirror();
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed =>
            {
                match event.physical_key {
                    KeyCode::KeyA if target.chord() => target.selected = true,
                    KeyCode::KeyV if target.chord() => {
                        target.arm_paste();
                        target.mirror();
                    }
                    KeyCode::KeyC if target.chord() => target.copy(),
                    KeyCode::Backspace if !target.chord() => {
                        target.clear_or_pop();
                        target.mirror();
                    }
                    KeyCode::Delete if !target.chord() => {
                        target.clear_or_pop();
                        target.mirror();
                    }
                    KeyCode::F2 => {
                        target.clear_all();
                        target.mirror();
                    }
                    KeyCode::Enter | KeyCode::NumpadEnter if !target.chord() => {
                        target.insert("\n");
                        target.mirror();
                    }
                    _ => {}
                }
            }
            _ => {}
        },
        _ => {}
    });
}

fn event_time_to_ping(next: &mut Instant) -> bool {
    let due = Instant::now() >= *next;
    if due {
        *next = Instant::now() + Duration::from_millis(300);
    }
    due
}
