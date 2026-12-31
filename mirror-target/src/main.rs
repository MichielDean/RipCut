// mirror-target — the e2e paste target used by the unified test harness on
// all three OSes: a real, focusable text window that mirrors its text buffer
// to disk (E2E_TARGET_OUT), so paste assertions read externally observable
// state instead of app APIs.
//
// It is an instrument, never the app and never installed: build.yml compiles
// it next to RipCut and only the e2e artifact stream carries it; installers
// build separately from the bundle/ paths.
//
// The buffer starts as "start" (parity with the per-OS targets it replaces)
// and is mirrored before window creation, so harness readiness is
// independent of runner window-server cold start.
//
// Architecture: the tao event loop thread handles only window/key events
// (plus the mac focus reassert), mutating shared state. An independent
// pump thread runs a guaranteed 100ms tick for everything the event loop
// cannot be trusted with on CI: the timer tick was starved there by
// keystroke storms (two ticks in a 2.5s paste window, seen across runs).
// The pump owns the single clipboard instance (one arboard object keeps
// the X11 selection ownership) and performs: the E2E_TARGET_CTRL 'clear'
// pump (the adapter's on-demand reset; keystroke resets are undeliverable
// on CI), paste resolution, copy requests, and the mirror.
//
// Paste resolution (why armed-and-diffed, not one-shot): the app's
// paste-back keystroke races its own clipboard write with no delivery
// guarantee on CI's Xvfb/tao stack, so the pump compares the clipboard
// against its arm-time snapshot (temporal: repeated identical pastes
// still insert) or inserts whatever is current at the deadline.
// When the write has already landed by arm time (dictation's restore
// overwrites the pasted content within RESTORE_SETTLE_MS of the
// keystroke, so a pure diff sees only the restore), the pre-window
// baseline decides: content equal to the arm snapshot but different
// from the clipboard as seen before the paste window is the pasted
// content and inserts on the next tick, ahead of any later overwrite.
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
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tao::event::{ElementState, Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::keyboard::KeyCode;
use tao::window::WindowBuilder;

const PUMP_PERIOD: Duration = Duration::from_millis(100);
const PASTE_DEADLINE: Duration = Duration::from_millis(2500);
// a clipboard sample older than this baseline grace is the pre-window
// content: a delivery's write lands, at most, within this window before
// the keystroke arms the paste (matching RipCut's RESTORE_SETTLE_MS
// settle margin), so a sample older than it holds what was on the board
// before the paste
const BASELINE_GRACE: Duration = Duration::from_millis(300);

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

#[derive(Default)]
struct Shared {
    text: String,
    selected: bool,
    chord: bool,
    focused: bool,
    copy_requested: bool,
    paste_arm_pending: bool,
    paste_armed_at: Option<Instant>,
    paste_clip_at_arm: String,
    paste_baseline: String,
    mirror_error_logged: bool,
}

impl Shared {
    fn insert(&mut self, s: &str) {
        if self.selected {
            self.text.clear();
            self.selected = false;
        }
        self.text.push_str(s);
    }
    fn clear_all(&mut self) {
        self.text.clear();
        self.selected = false;
        self.paste_armed_at = None;
    }
    fn clear_or_pop(&mut self) {
        if self.selected {
            self.text.clear();
            self.selected = false;
        } else {
            self.text.pop();
        }
    }
    fn mirror(&mut self, out_path: &str) {
        if let Err(e) = std::fs::write(out_path, self.text.as_bytes()) {
            if !self.mirror_error_logged {
                self.mirror_error_logged = true;
                eprintln!("mirror-target: mirror write failed: {e}");
            }
        }
    }
}

fn pump(shared: &Arc<Mutex<Shared>>, out_path: &str, ctrl_path: Option<String>) {
    // one clipboard instance for reads and writes: X11 selection
    // ownership lives with the last object that set text
    let mut clipboard = Clipboard::new().ok();
    let mut mirrored: Option<String> = None;
    // delayed clipboard sample: committed to `baseline` only once it is
    // older than BASELINE_GRACE, so `baseline` is the board's content
    // from before the current paste window (a delivery's write can land
    // inside the grace window before the keystroke arms the paste, and
    // pre-window is the side of the write the paste content must differ
    // from)
    let mut aging_sample: Option<(Instant, String)> = None;
    let mut baseline = clipboard
        .as_mut()
        .and_then(|cb| cb.get_text().ok())
        .unwrap_or_default();
    loop {
        std::thread::sleep(PUMP_PERIOD);
        let Ok(mut shared) = shared.lock() else { continue };
        // ctrl pump: 'clear' is the adapter's on-demand reset; consume the
        // sentinel so a stale file cannot keep clearing
        if let Some(p) = &ctrl_path {
            if let Ok(body) = std::fs::read_to_string(p) {
                let want = body.trim().eq_ignore_ascii_case("clear");
                let _ = std::fs::remove_file(p);
                if want && !(shared.text.is_empty() && !shared.selected) {
                    shared.clear_all();
                    shared.mirror(out_path);
                    mirrored = Some(shared.text.clone());
                }
            }
        }
        // commit the aged sample and sample the current clipboard: the
        // single read per tick drives the baseline, the arm snapshot, and
        // paste resolution alike
        if let Some((at, clip)) = &aging_sample {
            if at.elapsed() >= BASELINE_GRACE {
                baseline = clip.clone();
                aging_sample = None;
            }
        }
        let cur = clipboard
            .as_mut()
            .and_then(|cb| cb.get_text().ok())
            .unwrap_or_default();
        if aging_sample.is_none() {
            aging_sample = Some((Instant::now(), cur.clone()));
        }
        // arm a requested paste from this thread so the arm-time snapshot
        // and the tick reads use the same clipboard instance
        if shared.paste_arm_pending {
            shared.paste_arm_pending = false;
            shared.paste_clip_at_arm = cur.clone();
            shared.paste_armed_at = Some(Instant::now());
            shared.paste_baseline = baseline.clone();
        }
        // copy: the round-trip beat reads the buffer back off the board
        if shared.copy_requested {
            shared.copy_requested = false;
            if let Some(cb) = &mut clipboard {
                let _ = cb.set_text(shared.text.clone());
            }
        }
        // paste resolution: insert when the clipboard has moved off its
        // arm-time snapshot (the app's write landed late), when the board
        // differs from the pre-window baseline while matching the arm
        // snapshot (the write landed before the keystroke — dictation's
        // restore otherwise becomes the only diff and is pasted
        // instead), or whatever is current at the deadline
        if let Some(armed) = shared.paste_armed_at {
            let expired = armed.elapsed() > PASTE_DEADLINE;
            let cur_changed_since_arm = !cur.is_empty() && cur != shared.paste_clip_at_arm;
            let pre_window_write = !cur.is_empty()
                && !shared.paste_baseline.is_empty()
                && cur == shared.paste_clip_at_arm
                && cur != shared.paste_baseline;
            if pre_window_write {
                shared.insert(&cur);
                shared.paste_armed_at = None;
            } else if cur_changed_since_arm {
                if cur == shared.paste_baseline {
                    // the board came back to its pre-window content while
                    // the paste window was still open (a slow inject armed
                    // after the delivery's restore): the target's read at
                    // the keystroke saw the arm-time content, so that is
                    // what the paste inserts — never the restore's echo
                    let seen_at_arm = shared.paste_clip_at_arm.clone();
                    shared.insert(&seen_at_arm);
                } else {
                    // a late write landed between arm and now: the read
                    // sees it
                    shared.insert(&cur);
                }
                shared.paste_armed_at = None;
            } else if expired {
                shared.insert(&cur);
                shared.paste_armed_at = None;
            }
        }
        if mirrored.as_deref() != Some(shared.text.as_str()) {
            shared.mirror(out_path);
            mirrored = Some(shared.text.clone());
        }
    }
}

fn main() {
    let Ok(out_path_string) = std::env::var("E2E_TARGET_OUT") else {
        eprintln!("mirror-target: E2E_TARGET_OUT is required");
        std::process::exit(2);
    };
    if out_path_string.is_empty() {
        eprintln!("mirror-target: E2E_TARGET_OUT is required");
        std::process::exit(2);
    }
    let ctrl_path = std::env::var("E2E_TARGET_CTRL").ok().filter(|p| !p.is_empty());
    // readiness observable: mirror the startup buffer before any window
    // work, mirroring the Tk target's startup-mirror contract. The seed
    // lives in the SAME Shared the pump thread reads — a separate instance
    // would have the pump's first tick erase the buffer mirror (the
    // win/mac readiness failure in run 51734077017).
    let shared: Arc<Mutex<Shared>> = Arc::new(Mutex::new(Shared::default()));
    {
        let mut s = shared.lock().expect("mirror-target: startup poison");
        s.text = "start".to_string();
        s.mirror(&out_path_string);
    }
    eprintln!("mirror-target: started, startup buffer mirrored");

    std::thread::Builder::new()
        .name("pump".into())
        .spawn({
            let shared = shared.clone();
            let out_path_string = out_path_string.clone();
            move || pump(&shared, &out_path_string, ctrl_path)
        })
        .expect("mirror-target: pump thread");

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
    let keep_front = (std::env::var("E2E_TARGET_FRONTMOST").unwrap_or_default()) == "keep";
    let shared_for_events = shared.clone();

    event_loop.run(move |event, _, control_flow| match event {
        Event::NewEvents(StartCause::ResumeTimeReached { .. })
        | Event::NewEvents(StartCause::Init) => {
            if keep_front {
                let focused = shared_for_events.lock().map(|s| s.focused).unwrap_or(true);
                if should_reassert(focused) {
                    window.set_focus();
                    activate_app();
                }
            }
            // the pump thread owns all periodic work; on macOS the reassert
            // gate needs its own timer, on Linux X events wake the loop as
            // they arrive
            #[cfg(target_os = "macos")]
            {
                *control_flow = ControlFlow::WaitUntil(Instant::now() + PUMP_PERIOD);
            }
            #[cfg(not(target_os = "macos"))]
            {
                *control_flow = ControlFlow::Wait;
            }
        }
        Event::WindowEvent { event, .. } => match event {
            WindowEvent::CloseRequested => *control_flow = ControlFlow::Exit,
            WindowEvent::Focused(f) => {
                if let Ok(mut s) = shared_for_events.lock() {
                    s.focused = f;
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                let chord = m.control_key() || m.super_key();
                if let Ok(mut s) = shared_for_events.lock() {
                    s.chord = chord;
                }
            }
            WindowEvent::ReceivedImeText(s) => {
                if let Ok(mut sh) = shared_for_events.lock() {
                    if !sh.chord {
                        sh.insert(&s);
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed =>
            {
                if let Ok(mut sh) = shared_for_events.lock() {
                    match event.physical_key {
                        KeyCode::KeyA if sh.chord => sh.selected = true,
                        KeyCode::KeyV if sh.chord => sh.paste_arm_pending = true,
                        KeyCode::KeyC if sh.chord => sh.copy_requested = true,
                        KeyCode::Backspace if !sh.chord => sh.clear_or_pop(),
                        KeyCode::Delete if !sh.chord => sh.clear_or_pop(),
                        KeyCode::F2 => sh.clear_all(),
                        KeyCode::Enter | KeyCode::NumpadEnter if !sh.chord => sh.insert("\n"),
                        _ => {}
                    }
                }
            }
            _ => {}
        },
        _ => {}
    });
}
