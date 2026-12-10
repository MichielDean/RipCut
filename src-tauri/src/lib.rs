//! RipCut control plane.
//!
//! Bezel lifecycle (Rust owns store + selection entirely; frontend is a view):
//!   hold Ctrl/Cmd+Shift, tap V → bezel appears at the newest item
//!   tap the chord again        → step back one position
//!   release the modifiers      → selection is written to the clipboard and pasted
//!   digits 1-9/0               → jump to that position (0 = 10th)
//!   F                          → switch between history and favorites stores
//!   Shift+F                    → move selected item to favorites
//!   S                          → save selected item as a Desktop clipping file
//!   Shift+S                    → same, and remove it from the store ("save & delete")
//!   Esc                        → cancel

#[cfg(target_os = "windows")]
#[path = "keyhook.rs"]
mod keyhook;
#[cfg(target_os = "macos")]
#[path = "keyhook_placeholder.rs"]
pub mod keyhook_placeholder;

#[cfg(target_os = "windows")]
mod paste_win;
#[cfg(target_os = "macos")]
use keyhook_placeholder as keyhook;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
#[path = "keyhook_stub.rs"]
pub mod keyhook_placeholder;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
use keyhook_placeholder as keyhook;
mod selftest;
mod shots;
mod platform;
mod settings;
mod state;
mod updates;

#[cfg(target_os = "windows")]
use paste_win::{capture_foreground, restore_and_send_ctrl_v};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};
use tauri_plugin_global_shortcut::GlobalShortcutExt;

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

use state::AppState;
use settings::Settings;

#[cfg(target_os = "macos")]
use serde_json::json;

const VIEW_EVENT: &str = "view-updated";
const SHOW_EVENT: &str = "bezel-show";
const STEP_EVENT: &str = "bezel-step";
const PASTE_EVENT: &str = "paste-selected";

pub(crate) fn emit_view(app: &tauri::AppHandle<tauri::Wry>, state: &AppState) {
    if let Some(window) = app.get_webview_window("main") {
        // The bezel is a fixed overlay: always centered before becoming visible
        let _ = window.center();
        let _ = window.emit(VIEW_EVENT, state.view());
    }
}

/// Managed handle to the paste-bridge trigger channel; the focused bezel's
/// Enter (mac) and the e2e server both send through it.
pub struct PasteTx(pub Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>);

/// Runs a window operation on the main thread. macOS HIToolbox (TSM input
/// source queries during show/hide/focus) asserts the main queue and
/// segfaults when those run from a worker thread.
#[cfg(target_os = "macos")]
fn with_main_window<F>(app: &tauri::AppHandle<tauri::Wry>, op: &'static str, run: F)
where
    F: FnOnce(tauri::WebviewWindow<tauri::Wry>) + Send + 'static,
{
    if let Some(window) = app.get_webview_window("main") {
        if let Err(e) = app.run_on_main_thread(move || run(window)) {
            log::error!("main-thread {op} failed: {e}");
        }
    }
}

/// E2E command server, mac only (see the gating comment in run()).
/// Commands (one per line):
///   SHOW | BACK | FORWARD | PASTE | ABORT | HIDE | VIEW | SEARCH <text>
#[cfg(target_os = "macos")]
fn e2e_server(
    app: tauri::AppHandle<tauri::Wry>,
    overlay_visible: Arc<AtomicBool>,
    paste_armed: Arc<AtomicBool>,
    paste_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>,
) {
    use std::io::{BufRead, BufReader, Write};
    let listener = match std::net::TcpListener::bind(("127.0.0.1", 45722)) {
        Ok(l) => l,
        Err(e) => {
            log::error!("e2e server bind failed: {e}");
            return;
        }
    };
    for stream in listener.incoming().flatten() {
        let app = app.clone();
        let overlay_visible = overlay_visible.clone();
        let paste_armed = paste_armed.clone();
        let paste_tx = paste_tx.clone();
        std::thread::spawn(move || {
            let mut writer = match stream.try_clone() {
                Ok(w) => w,
                Err(_) => return,
            };
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let cmd = line.trim().to_string();
                log::info!("e2e cmd: {cmd}");
                let state: tauri::State<AppState> = app.state();
                match cmd.split_once(' ').unwrap_or((cmd.as_str(), "")) {
                    ("SHOW", _) => {
                        emit_view(&app, &state);
                        with_main_window(&app, "show", |window| {
                            window.center().ok();
                            window.show().ok();
                            window.set_focus().ok();
                        });
                        overlay_visible.store(true, Ordering::SeqCst);
                        paste_armed.store(true, Ordering::SeqCst);
                        let _ = writeln!(writer, "ok");
                    }
                    ("BACK", _) | ("FORWARD", _) => {
                        if cmd.starts_with("FORWARD") {
                            state.step_forward();
                        } else {
                            state.step_back();
                        }
                        emit_view(&app, &state);
                        let _ = writeln!(writer, "ok");
                    }
                    ("PASTE", _) => {
                        if let Some(tx) = paste_tx.lock().unwrap().as_ref() {
                            let _ = tx.send(());
                        }
                        let _ = writeln!(writer, "ok");
                    }
                    ("ABORT", _) => {
                        paste_armed.store(false, Ordering::SeqCst);
                        with_main_window(&app, "abort-hide", |window| {
                            let _ = window.hide();
                        });
                        overlay_visible.store(false, Ordering::SeqCst);
                        state::debug_file_log(&app, "e2e abort -> hide bezel");
                        let _ = writeln!(writer, "ok");
                    }
                    ("HIDE", _) => {
                        with_main_window(&app, "hide", |window| {
                            let _ = window.hide();
                        });
                        overlay_visible.store(false, Ordering::SeqCst);
                        let _ = writeln!(writer, "ok");
                    }
                    ("SEARCH", text) => {
                        let _ = state.toggle_search();
                        for c in text.chars() {
                            let _ = state.push_search_char(c);
                        }
                        with_main_window(&app, "search-show", |window| {
                            window.center().ok();
                            window.show().ok();
                            window.set_focus().ok();
                        });
                        overlay_visible.store(true, Ordering::SeqCst);
                        paste_armed.store(true, Ordering::SeqCst);
                        emit_view(&app, &state);
                        let _ = writeln!(writer, "ok");
                    }
                    ("VIEW", _) => {
                        let view = state.view();
                        let visible = app
                            .get_webview_window("main")
                            .map(|w| w.is_visible().unwrap_or(false))
                            .unwrap_or(false);
                        let json = json!({
                            "visible": visible,
                            "view": view,
                        });
                        let _ = writeln!(writer, "{json}");
                    }
                    _ => {
                        let _ = writeln!(writer, "unknown");
                    }
                }
            }
        });
    }
}

fn simulate_paste() -> Result<(), String> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    let mut enigo = Enigo::new(&Settings::default()).map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    let modifier = Key::Meta;
    #[cfg(not(target_os = "macos"))]
    let modifier = Key::Control;

    // The user may still hold Shift; release it so the paste isn't
    // interpreted as a selection.
    let _ = enigo.key(Key::Shift, Direction::Release);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(modifier, Direction::Press);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(Key::Unicode('v'), Direction::Click);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = enigo.key(modifier, Direction::Release);
    Ok(())
}

use tauri_plugin_global_shortcut::Shortcut as PluginShortcut;

/// Role resolution shared by the shortcut handler and the self-test: maps a
/// fired shortcut to main(0)/prev(1)/next(2)/none(255) using current settings.
pub fn resolve_role(fired: &PluginShortcut, settings: &settings::Settings) -> u8 {
    [
        (settings.hotkey.as_str(), 0u8),
        (settings.hotkey_prev.as_str(), 1u8),
        (settings.hotkey_next.as_str(), 2u8),
    ]
    .iter()
    .find_map(|(desc, r)| {
        Settings {
            hotkey: desc.to_string(),
            ..Settings::default()
        }
        .shortcut()
        .map(|candidate| {
            // HotKey equality includes its registration id; compare mods+key
            candidate.mods == fired.mods && candidate.key == fired.key
        })
        .unwrap_or(false)
        .then_some(*r)
    })
    .unwrap_or(255u8)
}

/// Writes panics to a fixed file so background threads (rdev listener, paste
/// bridge) surface crashes that would otherwise vanish with the process.
fn install_panic_logging() {
    let path = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .map(|base| {
            std::path::PathBuf::from(base)
                .join("app.ripcut.desktop")
                .join("ripcut-panics.log")
        });
    std::panic::set_hook(Box::new(move |info| {
        let message = format!(
            "[{}] PANIC: {}\n",
            chrono::Local::now().format("%H:%M:%S%.3f"),
            info
        );
        eprintln!("{}", message.trim());
        if let Some(path) = &path {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(file, "{}", message.trim());
            }
        }
    }));
}

pub fn run() {
    install_panic_logging();
    // E2E helper: report Accessibility trust for THIS binary and exit.
    #[cfg(target_os = "macos")]
    if std::env::args().any(|arg| arg == "--e2e-trusted") {
        let trusted = unsafe { AXIsProcessTrusted() };
        println!("trusted={}", trusted);
        std::process::exit(0);
    }
    // Shows the console Accessibility prompt ("RipCut would like to control
    // this computer") — the one grant a fresh build cannot do without a
    // single human Allow click on the Mac.
    #[cfg(target_os = "macos")]
    if std::env::args().any(|arg| arg == "--e2e-prompt") {
        keyhook::accessibility_prompt();
        std::process::exit(0);
    }
    // E2E diagnostic trace: record the raw argv of every helper invocation so
    // a fall-through to the full app is explainable from logs alone.
    if std::env::args().any(|a| a.starts_with("--e2e")) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(
            std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join("ripcut/e2e-args.txt"))
                .unwrap_or_else(|| std::path::PathBuf::from("/tmp/ripcut-e2e-args.txt")),
        ) {
            let _ = writeln!(
                f,
                "[{}] {:?} exe={:?}",
                chrono::Local::now().format("%H:%M:%S%.3f"),
                std::env::args().collect::<Vec<String>>(),
                std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            );
        }
    }
    // SSH-testable integration mode: no GUI, no display required.
    if std::env::args().any(|arg| arg == "--selftest") {
        std::process::exit(selftest::run_selftest());
    }
    // E2E helper: post the configured chord as real CGEvents (mac injection
    // path for the harness — avoids System Events automation permissions).
    #[cfg(target_os = "macos")]
    if let Some(chord) = std::env::args().filter(|a| a.starts_with("--e2e-chord=")).next() {
        keyhook::vk::post_chord(chord.trim_start_matches("--e2e-chord="));
        std::process::exit(0);
    }
    // Modifier helpers: the harness controls which chord is held, e.g.
    //   --e2e-holdpress=Ctrl+Shift   --e2e-modup=Shift+Ctrl
    // (order matters: the worker fires chord-release on the ctrl/cmd keyup)
    #[cfg(target_os = "macos")]
    if let Some(arg) = std::env::args().find(|a| a.starts_with("--e2e-holdpress")) {
        let mods = arg.split_once('=').map(|(_, v)| v).unwrap_or("");
        keyhook::vk::holdpress(mods);
        std::process::exit(0);
    }
    #[cfg(target_os = "macos")]
    if let Some(arg) = std::env::args().find(|a| a.starts_with("--e2e-modup")) {
        let mods = arg.split_once('=').map(|(_, v)| v).unwrap_or("");
        keyhook::vk::modup(mods);
        std::process::exit(0);
    }
    #[cfg(target_os = "macos")]
    if let Some(key) = std::env::args().filter(|a| a.starts_with("--e2e-tap=")).next() {
        keyhook::vk::tap_keycode((key.trim_start_matches("--e2e-tap=").parse::<i64>().unwrap_or(0)) as u16);
        std::process::exit(0);
    }
    // Taps a key WITH modifier flags, e.g. --e2e-tap-in=Ctrl+Shift+123 (left
    // arrow under a held chord) — the flag mask must be correct for the
    // global-shortcut layer (Carbon) to match registered hotkeys.
    #[cfg(target_os = "macos")]
    if let Some(arg) = std::env::args().filter(|a| a.starts_with("--e2e-tap-in=")).next() {
        keyhook::vk::tap_key_in(arg.trim_start_matches("--e2e-tap-in="));
        std::process::exit(0);
    }
    // Keyboard hook installs before Tauri machinery. Daemon mode (default):
    // a helper process owns the WH_KEYBOARD_LL hook and streams events to
    // the worker — the in-process hook's message queue never receives hook
    // notifications in this app (measured across the 2026-12-08 e2e runs);
    // RIPCT_INAPP_HOOK=1 selects the in-process A/B path instead.
    let (event_tx, event_rx) = std::sync::mpsc::channel::<keyhook::KeyEvent>();
    if let Some(hook_rx) = keyhook::install().ok() {
        std::thread::spawn(move || {
            for event in hook_rx {
                let _ = event_tx.send(event);
            }
        });
    }
    let overlay_visible = Arc::new(AtomicBool::new(false));
    let paste_armed = Arc::new(AtomicBool::new(false));
    let paste_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>> =
        Arc::new(Mutex::new(None));

    tauri::Builder::default()
        .manage(AppState::default())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            // Console + persistent file, so SSH-only machines can be
            // diagnosed without a console window.
            tauri_plugin_log::Builder::new()
                .level(if cfg!(debug_assertions) {
                    log::LevelFilter::Debug
                } else {
                    log::LevelFilter::Info
                })
                .targets([
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout),
                    tauri_plugin_log::Target::new(
                        tauri_plugin_log::TargetKind::LogDir { file_name: Some("ripcut".into()) },
                    ),
                ])
                .build(),
        )
        .setup(move |app| {
            let app_handle = app.handle().clone();
            app.manage(PasteTx(paste_tx.clone()));

            // Settings: loaded before anything they configure
            let settings_path = settings::settings_path(&app_handle);
            let settings = settings_path
                .as_ref()
                .map(settings::Settings::load)
                .unwrap_or_default();
            if let Some(path) = settings_path.clone() {
                settings.save(&path);
            }
            let hotkey_desc = settings.hotkey.clone();
            
            let _shortcut = settings.shortcut();

            // Accessibility: report trust; the grant is raised via System
            // Settings (+ > /Applications/RipCut.app). The in-process
            // AXIsProcessTrustedWithOptions prompt crashes inside
            // HIServices/objc in this Tauri context — don't call it.
            #[cfg(target_os = "macos")]
            {
                let trusted = unsafe { AXIsProcessTrusted() };
                state::debug_file_log(&app_handle, &format!("setup: trusted={trusted}"));
                if !trusted {
                    log::warn!("not Accessibility-trusted; keyboard events will be dropped until granted");
                }
            }
            app.manage(settings.clone());

            // Platform status: how shortcuts and paste currently work on
            // this session (Linux Wayland fallback surfaces it in the bezel).
            let status_cell = platform::status_cell();
            app.manage(status_cell.clone());

            // Deterministic mode check: what URL is the webview actually wired to?
            let config = app.config();
            log::info!(
                "frontend: dev_url={:?} frontend_dist={:?}",
                config.build.dev_url,
                config.build.frontend_dist
            );

            log::info!("settings loaded: hotkey={:?} history-limit={}", hotkey_desc, settings.history_limit);

            // State wiring: history limit, persistence, clipping dir
            {
                let state: tauri::State<AppState> = app.state();
                state.set_limits(settings.history_limit);
                if let Some(path) = settings::images_path(&app_handle) {
                    state.set_images_dir(path);
                }
                let shots_mode =
                    std::env::args().any(|arg| arg == "--shots" || arg.starts_with("--shots="));
                // Shots mode runs on deterministic sample content only: real
                // stores stay untouched (nothing is loaded or persisted).
                if !shots_mode {
                    if let Some(path) = settings::stores_path(&app_handle) {
                        state.set_persist_path(path);
                        state.load_persisted();
                    }
                }
                state.set_save_dir(settings::clipping_dir());
            }

            // Keyboard hook: installs a minimal low-level hook and a worker
            // that handles chord release + bezel keys (digits, F, S, Esc).
            {
                let overlay_visible = overlay_visible.clone();
                let paste_tx = paste_tx.clone();
                let paste_armed = paste_armed.clone();
                let app_handle = app_handle.clone();
                let last_paste: Arc<Mutex<Option<std::time::Instant>>> =
                    Arc::new(Mutex::new(None));
                // event_rx from run() scope: consumed here (single receiver)


                std::thread::spawn(move || {
                    let last_paste = last_paste;
                    let overlay_visible = overlay_visible;
                    let shift_held = Arc::new(AtomicBool::new(false));
                    let ctrl_held = Arc::new(AtomicBool::new(false));
                    let on_event = move |event: keyhook::KeyEvent| {
                        let keyhook::KeyEvent { is_press, vk } = event;

                        #[cfg(debug_assertions)]
                        state::debug_file_log(
                            &app_handle,
                            &format!("keypress event: press={} vk={vk:#06x}", is_press),
                        );

                        if keyhook::vk::is_modifier(vk) {
                            if is_press && (vk == keyhook::vk::SHIFT_L || vk == keyhook::vk::SHIFT_R) {
                                shift_held.store(true, Ordering::SeqCst);
                            } else if is_press && (vk == keyhook::vk::CTRL_L || vk == keyhook::vk::CTRL_R) {
                                ctrl_held.store(true, Ordering::SeqCst);
                            } else if !is_press && (vk == keyhook::vk::SHIFT_L || vk == keyhook::vk::SHIFT_R) {
                                shift_held.store(false, Ordering::SeqCst);
                            }

                            // ctrl keyup falls through as the chord release
                            // (only when the configured chord uses Ctrl)
                            let is_ctrl_up = !is_press
                                && (vk == keyhook::vk::CTRL_L || vk == keyhook::vk::CTRL_R);
                            let chord_uses_ctrl = is_ctrl_up
                                && app_handle
                                    .state::<settings::Settings>()
                                    .hotkey
                                    .to_lowercase()
                                    .split('+')
                                    .any(|t| matches!(t.trim(), "ctrl" | "control" | "cmd" | "command"));
                            if !chord_uses_ctrl {
                                return;
                            }
                            state::debug_file_log(&app_handle, "chord ctrl released");
                            if !paste_armed.load(Ordering::SeqCst) {
                                return;
                            }
                            paste_armed.store(false, Ordering::SeqCst);
                            if let Some(tx) = paste_tx.lock().unwrap().as_ref() {
                                let _ = tx.send(());
                            }
                            return;
                        }

                        if !is_press {
                            return;
                        }

                        {
                            #[cfg(debug_assertions)]
                            state::debug_file_log(
                                &app_handle,
                                &format!("keypress event: press={} vk={vk:#06x}", is_press),
                            );

                            if vk == keyhook::vk::SPACE {
                                state::debug_file_log(
                                    &app_handle,
                                    &format!(
                                        "space keypress: ctrl={} shift={} overlay={}",
                                        ctrl_held.load(Ordering::SeqCst),
                                        shift_held.load(Ordering::SeqCst),
                                        overlay_visible.load(Ordering::SeqCst)
                                    ),
                                );
                            }
                        }

                        // Gate on the real window state, not a flag
                        let visible = app_handle
                            .get_webview_window("main")
                            .map(|window| window.is_visible().unwrap_or(false))
                            .unwrap_or(false);
                        if !visible {
                            return;
                        }
                        let state: tauri::State<AppState> = app_handle.state();
                        let shift = shift_held.load(Ordering::SeqCst);
                        let searching = state.view().searching;
                        match vk {
                            keyhook::vk::ESC => {
                                if searching {
                                    // Esc exits search first, leaves the bezel open
                                    let _ = state.clear_search();
                                    emit_view(&app_handle, &state);
                                    return;
                                }
                                if let Some(window) = app_handle.get_webview_window("main") {
                                    let _ = window.hide();
                                }
                                overlay_visible.store(false, Ordering::SeqCst);
                            }
                            keyhook::vk::TAB => {
                                state::debug_file_log(&app_handle, "TAB pressed -> toggling search");
                                let _ = state.toggle_search();
                                // searching is sticky: releasing the chord
                                // must not paste (that's Tab's whole purpose)
                                paste_armed.store(false, Ordering::SeqCst);
                                emit_view(&app_handle, &state);
                            }
                            keyhook::vk::RETURN => {
                                state::debug_file_log(&app_handle, "ENTER pressed in bezel");
                                if let Some(tx) = paste_tx.lock().unwrap().as_ref() {
                                    let _ = tx.send(());
                                }
                                overlay_visible.store(false, Ordering::SeqCst);
                            }
                            keyhook::vk::UP => {
                                state.step_forward();
                                emit_view(&app_handle, &state);
                            }
                            keyhook::vk::DOWN => {
                                state.step_back();
                                emit_view(&app_handle, &state);
                            }
                            // walk keys under the held chord: the daemon
                            // stream is the only dispatcher once the bezel
                            // is visible (the shortcut handler skips then)
                            keyhook::vk::LEFT => {
                                state.step_back();
                                emit_view(&app_handle, &state);
                            }
                            keyhook::vk::RIGHT => {
                                state.step_forward();
                                emit_view(&app_handle, &state);
                            }
                            keyhook::vk::BACKSPACE => {
                                if searching {
                                    let _ = state.pop_search_char();
                                    emit_view(&app_handle, &state);
                                }
                            }
                            keyhook::vk::SPACE => {
                                // chord abort: Ctrl+Shift+Space closes the bezel
                                let chord = ctrl_held.load(Ordering::SeqCst)
                                    && shift_held.load(Ordering::SeqCst);
                                if chord {
                                    state::debug_file_log(&app_handle, "chord+space -> abort bezel");
                                    paste_armed.store(false, Ordering::SeqCst);
                                    if let Some(window) = app_handle.get_webview_window("main") {
                                        let _ = window.hide();
                                    }
                                    overlay_visible.store(false, Ordering::SeqCst);
                                } else if searching {
                                    let _ = state.push_search_char(' ');
                                    emit_view(&app_handle, &state);
                                }
                            }
                            keyhook::vk::A..=keyhook::vk::Z => {
                                let letter = (vk as u8 - b'A' + b'a') as char;
                                if searching {
                                    let _ = state.push_search_char(letter);
                                } else if letter == 'f' && shift {
                                    let _ = state.favorite_selected();
                                } else if letter == 's' {
                                    match state.save_selected_to_file(shift) {
                                        Some(path) => log::info!("clipping saved: {}", path.display()),
                                        None => log::error!("clipping save failed"),
                                    }
                                } else if letter == 'f' {
                                    let _ = state.toggle_store();
                                }
                                emit_view(&app_handle, &state);
                            }
                            vk if keyhook::vk::digit(vk).is_some() => {
                                let digit = keyhook::vk::digit(vk).unwrap() as usize;
                                if searching {
                                    let _ = state.push_search_char(std::char::from_digit(digit as u32, 10).unwrap());
                                } else {
                                    state.jump(digit);
                                }
                                emit_view(&app_handle, &state);
                            }
                            _ => {}
                        }
                    };
                    // one event at a time, outside the hook callback (hook
                    // callbacks must never block — Windows silently removes
                    // a slow low-level hook)
                    while let Ok(event) = event_rx.recv() {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            on_event(event)
                        }));
                    }
                });
            }

            // Paste bridge: on chord release, write the selected item and paste it.
            {
                let app_handle = app_handle.clone();
                let status_cell = status_cell.clone();
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                *paste_tx.lock().unwrap() = Some(tx);

                std::thread::spawn({
                    let paste_armed = paste_armed.clone();
                    move || {
                    while rx.recv().is_ok() {
                        log::debug!("paste bridge triggered");
                        // Exactly one paste per trigger: Enter (bezel) or the
                        // chord release or the e2e server each send here; a
                        // chord release right after an Enter paste (bezel
                        // already closed) must not paste again.
                        paste_armed.store(false, Ordering::SeqCst);
                        let state: tauri::State<AppState> = app_handle.state();
                        match state.selected_item() {
                            Some(item) => {
                                log::info!(
                                    "pasting item: {:?} ({} bytes)",
                                    item.content.chars().take(40).collect::<String>(),
                                    item.content.len()
                                );
                                state::debug_file_log(
                                    &app_handle,
                                    &format!("bridge: pasting item {:?}", item.content),
                                );
                                // hide first so focus returns to the app the
                                // user came from, then send Ctrl+V there
                                #[cfg(target_os = "macos")]
                                with_main_window(&app_handle, "bridge-hide", |window| {
                                    let _ = window.hide();
                                });
                                #[cfg(not(target_os = "macos"))]
                                if let Some(window) = app_handle.get_webview_window("main") {
                                    let _ = window.hide();
                                }
                                write_selected_item(&app_handle, &item);
                                // the paste simulation itself: mac runs it on
                                // the main thread (enigo touches HIToolbox
                                // input-source state, which asserts the main
                                // queue and segfaults from a worker thread)
                                #[cfg(target_os = "macos")]
                                {
                                    use std::sync::mpsc;
                                    let (tx, rx) = mpsc::channel::<Result<(), String>>();
                                    if let Err(e) = app_handle.run_on_main_thread(move || {
                                        let _ = tx.send(simulate_paste());
                                    }) {
                                        log::error!("main-thread paste hop failed: {e}");
                                    }
                                    let result = rx.recv().unwrap_or_else(|e| Err(format!("paste recv: {e}")));
                                    state::debug_file_log(
                                        &app_handle,
                                        &format!("bridge: clipboard write done, pasting: {result:?}"),
                                    );
                                }
                                #[cfg(target_os = "windows")]
                                state::debug_file_log(
                                    &app_handle,
                                    &format!("bridge: clipboard write done, pasting: {:?}", restore_and_send_ctrl_v()),
                                );
                                #[cfg(target_os = "linux")]
                                match platform::linux::paste_back() {
                                    Ok(mechanism) => log::info!("paste-back sent via {mechanism}"),
                                    Err(e) => {
                                        // The clipboard write already landed:
                                        // the item is ready for a manual
                                        // Ctrl+V; the status chip explains the
                                        // missing key-injection helper.
                                        log::error!("paste-back failed: {e}");
                                        if let Ok(mut s) = status_cell.lock() {
                                            s.paste = Some("unavailable".into());
                                        }
                                    }
                                }
                                let _ = app_handle.emit(PASTE_EVENT, ());
                                if app_handle
                                    .state::<settings::Settings>()
                                    .move_pasted_to_top
                                {
                                    app_handle.state::<AppState>().promote_pasted();
                                    log::debug!("promoted pasted clip to top");
                                }
                            }
                            None => {
                                log::warn!("paste bridge: nothing selected");
                                #[cfg(target_os = "macos")]
                                with_main_window(&app_handle, "bridge-hide-none", |window| {
                                    let _ = window.hide();
                                });
                                #[cfg(not(target_os = "macos"))]
                                if let Some(window) = app_handle.get_webview_window("main") {
                                    let _ = window.hide();
                                }
                            }
                        }
                        state.clear_search();
                    }
                    }
                });
            }

            // e2e server copies (taken before the handler moves the arcs)
            #[cfg(target_os = "macos")]
            let (e2e_overlay, e2e_paste_armed, e2e_paste_tx) =
                (overlay_visible.clone(), paste_armed.clone(), paste_tx.clone());

            // Global shortcuts: main chord (show/cycle), walk-back, walk-forward
            {
                let shortcuts: Vec<(tauri_plugin_global_shortcut::Shortcut, u8)> = [
                    (&settings.hotkey, 0u8),
                    (&settings.hotkey_prev, 1u8),
                    (&settings.hotkey_next, 2u8),
                ]
                .iter()
                .filter_map(|(desc, role)| {
                    let parsed = Settings {
                        hotkey: (*desc).clone(),
                        ..Settings::default()
                    }
                    .shortcut()?;
                    Some((parsed, *role))
                })
                .collect();

                let register_errors: Vec<String> = {
                    let _shortcuts_for_handler = shortcuts.clone();

                    // Wayland session: the X11 hotkey path cannot be trusted
                    // (grabs land on the XWayland server and fight the
                    // compositor) — the portal owns the hotkeys instead.
                    // Written as two sibling cfg blocks (not if/else on a
                    // cfg'd condition): stripping the linux branch under
                    // cfg must leave the non-linux branch as the sole value
                    // of this block.
                    #[cfg(target_os = "linux")]
                    if platform::linux::session_is_wayland() {
                        log::info!(
                            "wayland session: skipping X11 hotkey registration, using the portal GlobalShortcuts fallback"
                        );
                        platform::spawn_portal_fallback(
                            app_handle.clone(),
                            (
                                settings.hotkey.clone(),
                                settings.hotkey_prev.clone(),
                                settings.hotkey_next.clone(),
                            ),
                            overlay_visible.clone(),
                            paste_armed.clone(),
                            status_cell.clone(),
                        );
                        Vec::new()
                    } else {
                        app.handle().plugin(
                            tauri_plugin_global_shortcut::Builder::new()
                                .with_handler(move |app, fired, event| {
                                    log::debug!("shortcut handler fired: {fired:?} {event:?}");
                                    if event.state()
                                        != tauri_plugin_global_shortcut::ShortcutState::Pressed
                                    {
                                        return;
                                    }
                                    // which shortcut fired? Resolve against the
                                    // CURRENT settings — a runtime snapshot would
                                    // strand hotkeys saved after launch.
                                    let current = app.state::<settings::Settings>();
                                    let role = resolve_role(&fired, &current);
                                    if role == 255u8 {
                                        return;
                                    }
                                    platform::dispatch_role(app, role, &overlay_visible, &paste_armed);
                                })
                                .build(),
                        )?;
                        let mut errors = Vec::new();
                        for (shortcut, _) in &shortcuts {
                            if let Err(e) = app.global_shortcut().register(shortcut.clone()) {
                                errors.push(format!("{:?}: {e}", shortcut));
                            }
                        }
                        errors
                    }

                    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
                    {
                        app.handle().plugin(
                            tauri_plugin_global_shortcut::Builder::new()
                                .with_handler(move |app, fired, event| {
                                    log::debug!("shortcut handler fired: {fired:?} {event:?}");
                                    if event.state()
                                        != tauri_plugin_global_shortcut::ShortcutState::Pressed
                                    {
                                        return;
                                    }
                                    // which shortcut fired? Resolve against the
                                    // CURRENT settings — a runtime snapshot would
                                    // strand hotkeys saved after launch.
                                    let current = app.state::<settings::Settings>();
                                    let role = resolve_role(&fired, &current);
                                    if role == 255u8 {
                                        return;
                                    }
                                    platform::dispatch_role(app, role, &overlay_visible, &paste_armed);
                                })
                                .build(),
                        )?;
                        let mut errors = Vec::new();
                        for (shortcut, _) in &shortcuts {
                            if let Err(e) = app.global_shortcut().register(shortcut.clone()) {
                                errors.push(format!("{:?}: {e}", shortcut));
                            }
                        }
                        errors
                    }

                    // Windows: the daemon LL-hook stream sees every key, but
                    // it only acts while the bezel is open. Reintroducing the
                    // global-shortcut plugin gives the bezel its opener; the
                    // handler skips while the bezel is visible so each key is
                    // dispatched exactly once (daemon owns the visible state;
                    // shortcuts own the closed state).
                    #[cfg(target_os = "windows")]
                    {
                        app.handle().plugin(
                            tauri_plugin_global_shortcut::Builder::new()
                                .with_handler(move |app, fired, event| {
                                    log::debug!("shortcut handler fired: {fired:?} {event:?}");
                                    if event.state()
                                        != tauri_plugin_global_shortcut::ShortcutState::Pressed
                                    {
                                        return;
                                    }
                                    let visible = app
                                        .get_webview_window("main")
                                        .map(|w| w.is_visible().unwrap_or(false))
                                        .unwrap_or(false);
                                    if visible {
                                        return;
                                    }
                                    let current = app.state::<settings::Settings>();
                                    let role = resolve_role(&fired, &current);
                                    if role == 255u8 {
                                        return;
                                    }
                                    platform::dispatch_role(app, role, &overlay_visible, &paste_armed);
                                })
                                .build(),
                        )?;
                        let mut errors = Vec::new();
                        for (shortcut, _) in &shortcuts {
                            if let Err(e) = app.global_shortcut().register(shortcut.clone()) {
                                errors.push(format!("{:?}: {e}", shortcut));
                            }
                        }
                        errors
                    }
                };
                if register_errors.is_empty() {
                    #[cfg(target_os = "linux")]
                    if platform::linux::session_is_wayland() {
                        log::info!("wayland: shortcuts delegated to the portal (main={:?} prev={:?} next={:?})", settings.hotkey, settings.hotkey_prev, settings.hotkey_next);
                    } else {
                    log::info!(
                        "global shortcuts registered (X11): main={:?} prev={:?} next={:?}",
                        settings.hotkey,
                        settings.hotkey_prev,
                        settings.hotkey_next
                    );
                    }
                    #[cfg(not(target_os = "linux"))]
                    log::info!(
                        "global shortcuts registered: main={:?} prev={:?} next={:?}",
                        settings.hotkey,
                        settings.hotkey_prev,
                        settings.hotkey_next
                    );
                } else {
                    log::error!("some global shortcuts failed to register: {register_errors:?}");
                }
            }

            // Tray: show / clear / quit
            {
                let show_item = MenuItemBuilder::with_id("show", "Show RipCut").build(app)?;
                let settings_item =
                    MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
                let clear_item = MenuItemBuilder::with_id("clear", "Clear history").build(app)?;
                let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
                let menu = MenuBuilder::new(app)
                    .item(&show_item)
                    .separator()
                    .item(&settings_item)
                    .separator()
                    .item(&clear_item)
                    .separator()
                    .item(&quit_item)
                    .build()?;

                let default_icon =
                    app.default_window_icon().expect("window icon missing from bundle");
                let _tray = TrayIconBuilder::new()
                    .icon(default_icon.clone())
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .tooltip("RipCut")
                    .on_menu_event(move |app, event| {
                        let state: tauri::State<AppState> = app.state();
                        match event.id().as_ref() {
                            "show" => {
                                emit_view(app, &state);
                                if let Some(window) = app.get_webview_window("main") {
                                    window.show().ok();
                                    window.set_focus().ok();
                                    let _ = window.center();
                                }
                            }
                            "clear" => {
                                state.clear_history();
                                emit_view(app, &state);
                            }
                            "settings" => {
                                if let Some(window) = app.get_webview_window("settings") {
                                    window.show().ok();
                                    window.set_focus().ok();
                                    let _ = window.center();
                                }
                            }
                            "quit" => {
                                app.exit(0);
                            }
                            _ => {}
                        }
                    })
                    .on_tray_icon_event(|tray, event| {
                        // Left click shows the bezel; double click does the same
                        // for users who expect app-launch behavior.
                        let show = matches!(
                            event,
                            tauri::tray::TrayIconEvent::Click {
                                button: tauri::tray::MouseButton::Left,
                                button_state: tauri::tray::MouseButtonState::Up,
                                ..
                            }
                        ) || matches!(event, tauri::tray::TrayIconEvent::DoubleClick { .. });
                        if !show {
                            return;
                        }
                        let app = tray.app_handle();
                        let state: tauri::State<AppState> = app.state();
                        emit_view(app, &state);
                        if let Some(window) = app.get_webview_window("main") {
                            window.show().ok();
                            window.set_focus().ok();
                        }
                    })
                    .build(app)?;
            }

            // The bezel is always re-centered: it's a fixed overlay like
            // Flycut's, not a movable window.
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.center();
            }

            // Settings window: hide on close, the app lives in the tray
            if let Some(window) = app.get_webview_window("settings") {
                let window_clone = window.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = window_clone.hide();
                    }
                });
            }

            // Closing the window hides it instead of quitting
            if let Some(window) = app.get_webview_window("main") {
                // Windows-only quirk: WebView2 fails with "Invalid window
                // handle" when a window is created with visible:false, so the
                // window is always created visible, then hidden when the user
                // asked for a minimized start.
                if settings.start_minimized {
                    let _ = window.hide();
                }
                let window_clone = window.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = window_clone.hide();
                    }
                });
            }

            // If the user opted to NOT start minimized, show the bezel — but
            // still without stealing focus from the current window.
            if !settings.start_minimized {
                let state: tauri::State<AppState> = app.state();
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.center();
                    let _ = window.emit(VIEW_EVENT, state.view());
                    window.show().ok();
                }
            }

            // Start the clipboard watcher once the window exists
            {
                let app_handle = app_handle.clone();
                std::thread::spawn(move || {
                    state::watch_clipboard(app_handle, VIEW_EVENT);
                });
            }

            // Marketing/release-report screenshots: real windows, committed
            // to the repo, refreshed by every full test run.
            if std::env::args().any(|a| a == "--shots" || a.starts_with("--shots=")) {
                shots::run_shots(app_handle.clone());
            }

            // E2E driver: a loopback-only command server that exercises the
            // same bezel code paths the keyboard would. macOS event taps
            // never deliver keyboard events from synthetic CGEvent posts on
            // this machine (verified via ripcut-tap.log), and Carbon
            // hotkeys do not fire for them either — so over SSH the harness
            // cannot drive hotkeys. Gated by a marker file, loopback only.
            #[cfg(target_os = "macos")]
            if std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join("ripcut/.e2e"))
                .map(|p| p.exists())
                .unwrap_or(false)
            {
                log::info!("e2e server starting on 127.0.0.1:45722");
                std::thread::spawn(move || e2e_server(
                    app_handle, e2e_overlay, e2e_paste_armed, e2e_paste_tx,
                ));
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            state::get_view,
            settings::suspend_global_hotkeys,
            settings::resume_global_hotkeys,
            state::cancel_bezel,
            state::bezel_step,
            state::bezel_jump,
            state::bezel_search_toggle,
            state::bezel_search_char,
            state::bezel_search_back,
            state::paste_selected,
            platform::platform_status,
            settings::get_settings,
            settings::update_settings,
            updates::check_update,
            updates::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ripcut application");
}

fn write_selected_item(app: &tauri::AppHandle<tauri::Wry>, item: &state::HistoryItem) {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    let state = app.state::<state::AppState>();
    match &item.kind {
        state::ItemKind::Text => {
            state.mark_self_paste(&item.content);
            app.clipboard()
                .write_text(item.content.clone())
                .map_err(|e| {
                    log::error!("failed to write clipboard: {e}");
                })
                .ok();
        }
        state::ItemKind::Image { file, .. } => {
            let Some(path) = state.image_path(file) else {
                log::error!("image paste: images dir unknown for {file}");
                return;
            };
            let decoded = match image::open(&path) {
                Ok(img) => image::DynamicImage::into_rgba8(img),
                Err(e) => {
                    log::error!("image paste: decode failed: {e}");
                    return;
                }
            };
            let (width, height) = (decoded.width(), decoded.height());
            state.mark_self_paste(&item.content);
            let clipboard_image = tauri::image::Image::new_owned(decoded.into_raw(), width, height);
            let _ = app.clipboard().write_image(&clipboard_image).map_err(|e| {
                log::error!("image paste: clipboard write failed: {e}");
            });
        }
    }
}
