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
mod paste_win;
mod selftest;
mod settings;
mod state;

#[cfg(target_os = "windows")]
use paste_win::{capture_foreground, restore_and_send_ctrl_v};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rdev::{listen, Event, EventType, Key};
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};
use tauri_plugin_global_shortcut::GlobalShortcutExt;

use state::AppState;
use settings::Settings;

const VIEW_EVENT: &str = "view-updated";
const SHOW_EVENT: &str = "bezel-show";
const STEP_EVENT: &str = "bezel-step";
const PASTE_EVENT: &str = "paste-selected";

fn emit_view(app: &tauri::AppHandle<tauri::Wry>, state: &AppState) {
    if let Some(window) = app.get_webview_window("main") {
        // The bezel is a fixed overlay: always centered before becoming visible
        let _ = window.center();
        let _ = window.emit(VIEW_EVENT, state.view());
    }
}

/// The rdev key of the configured chord's release key (Cmd on macOS when the
/// hotkey uses Cmd/Super, else Ctrl).
fn chord_release_key(hotkey: &str) -> Key {
    let uses_super = hotkey
        .split('+')
        .any(|t| matches!(t.trim().to_ascii_lowercase().as_str(), "cmd" | "meta" | "super"));
    let right = |left: Key| if left == Key::MetaLeft { Key::MetaRight } else { Key::ControlRight };
    if uses_super {
        right(Key::MetaLeft)
    } else {
        right(Key::ControlLeft)
    }
}

fn matches_chord_modifier(key: &Key, release: Key) -> bool {
    let left = if release == Key::MetaRight { Key::MetaLeft } else { Key::ControlLeft };
    *key == release || *key == left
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
    // SSH-testable integration mode: no GUI, no display required.
    if std::env::args().any(|arg| arg == "--selftest") {
        std::process::exit(selftest::run_selftest());
    }
    let overlay_visible = Arc::new(AtomicBool::new(false));
    let paste_armed = Arc::new(AtomicBool::new(false));
    let paste_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>> =
        Arc::new(Mutex::new(None));

    tauri::Builder::default()
        .manage(AppState::default())
        .plugin(tauri_plugin_clipboard_manager::init())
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
            let _release_key_unused = ();
            let _shortcut = settings.shortcut();
            app.manage(settings.clone());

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
                if let Some(path) = settings::stores_path(&app_handle) {
                    state.set_persist_path(path);
                    state.load_persisted();
                }
                state.set_save_dir(settings::clipping_dir());
            }

            // rdev listener: chord release + bezel keys (digits, F, S, Esc).
            //
            // The callback MUST stay microsecond-cheap: Windows silently
            // removes a low-level keyboard hook whose callback exceeds
            // LowLevelHooksTimeout ("works, then stops working"). So the
            // callback only forwards the event over a channel and a worker
            // thread does all the real handling.
            {
                let (event_tx, event_rx) =
                    std::sync::mpsc::channel::<rdev::Event>();
                let event_tx = Arc::new(event_tx);

                let overlay_visible = overlay_visible.clone();
                let paste_tx = paste_tx.clone();
                let paste_armed = paste_armed.clone();
                let app_handle_for_listener = app_handle.clone();
                let app_handle = app_handle.clone();
                let last_paste: Arc<Mutex<Option<std::time::Instant>>> =
                    Arc::new(Mutex::new(None));

                std::thread::spawn(move || {
                    let app_handle = app_handle_for_listener;
                    let app_handle = app_handle.clone();
                    let callback = move |event: Event| {
                        // one lock-free send; the worker does the rest
                        let _ = event_tx.send(event);
                    };
                    std::thread::spawn(move || {
                        if let Err(error) = listen(callback) {
                            state::debug_file_log(
                                &app_handle,
                                &format!("rdev listen failed: {error:?}"),
                            );
                            log::error!("failed to listen to keyboard events: {error:?}");
                        }
                    });
                });

                std::thread::spawn(move || {
                    let last_paste = last_paste;
                    let overlay_visible = overlay_visible;
                    let shift_held = Arc::new(AtomicBool::new(false));
                    let ctrl_held = Arc::new(AtomicBool::new(false));
                    let on_event = move |event: Event| {
                        match event.event_type {
                            EventType::KeyPress(key) => {
                                #[cfg(debug_assertions)]
                                state::debug_file_log(
                                    &app_handle,
                                    &format!("keypress event: {key:?}"),
                                );
                                if matches!(key, Key::ShiftLeft | Key::ShiftRight) {
                                    shift_held.store(true, Ordering::SeqCst);
                                    return;
                                }
                                if matches!(key, Key::ControlLeft | Key::ControlRight) {
                                    ctrl_held.store(true, Ordering::SeqCst);
                                    log::debug!("rdev keypress: {key:?}");
                                    return;
                                }
                                if key == Key::Space {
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
                                match key {
                                    Key::Escape => {
                                        if searching {
                                            // Esc exits search first, leaves the bezel open
                                            let _ = state.clear_search();
                                            emit_view(&app_handle, &state);
                                            return;
                                        }
                                        if let Some(window) = app_handle.get_webview_window("main")
                                        {
                                            let _ = window.hide();
                                        }
                                        overlay_visible.store(false, Ordering::SeqCst);
                                    }
                                    Key::Tab => {
                                        state::debug_file_log(&app_handle, "TAB pressed -> toggling search");
                                        let _ = state.toggle_search();
                                        // searching is sticky: releasing the chord
                                        // must not paste (that's Tab's whole purpose)
                                        paste_armed.store(false, Ordering::SeqCst);
                                        emit_view(&app_handle, &state);
                                    }
                                    Key::Return => {
                                        state::debug_file_log(&app_handle, "ENTER pressed in bezel");
                                        // paste the selected (possibly searched) item
                                        if let Some(tx) = paste_tx.lock().unwrap().as_ref() {
                                            let _ = tx.send(());
                                        }
                                        overlay_visible.store(false, Ordering::SeqCst);
                                    }
                                    Key::UpArrow => {
                                        state.step_forward();
                                        emit_view(&app_handle, &state);
                                    }
                                    Key::DownArrow => {
                                        state.step_back();
                                        emit_view(&app_handle, &state);
                                    }
                                    Key::Backspace => {
                                        if searching {
                                            let _ = state.pop_search_char();
                                            emit_view(&app_handle, &state);
                                        }
                                    }
                                    Key::Space => {
                                        // chord abort: Ctrl+Shift+Space closes the bezel
                                        let chord = ctrl_held.load(Ordering::SeqCst)
                                            && shift_held.load(Ordering::SeqCst);
                                        if chord {
                                            log::debug!("chord+space -> abort bezel");
                                            state::debug_file_log(
                                                &app_handle,
                                                "chord+space -> abort bezel",
                                            );
                                            // disarm: the upcoming modifier release
                                            // must NOT paste an aborted selection
                                            paste_armed.store(false, Ordering::SeqCst);
                                            if let Some(window) =
                                                app_handle.get_webview_window("main")
                                            {
                                                let _ = window.hide();
                                            }
                                            overlay_visible.store(false, Ordering::SeqCst);
                                        } else if searching {
                                            let _ = state.push_search_char(' ');
                                            emit_view(&app_handle, &state);
                                        }
                                    }
                                    Key::KeyF => {
                                        if searching {
                                            let _ = state.push_search_char('f');
                                        } else if shift {
                                            let _ = state.favorite_selected();
                                        } else {
                                            let _ = state.toggle_store();
                                        }
                                        emit_view(&app_handle, &state);
                                    }
                                    Key::KeyS => {
                                        if searching {
                                            let _ = state.push_search_char('s');
                                        } else {
                                            match state.save_selected_to_file(shift) {
                                                Some(path) => {
                                                    log::info!("clipping saved: {}", path.display())
                                                }
                                                None => log::error!("clipping save failed"),
                                            }
                                        }
                                        emit_view(&app_handle, &state);
                                    }
                                    key @ (Key::KeyA
                                    | Key::KeyB
                                    | Key::KeyC
                                    | Key::KeyD
                                    | Key::KeyE
                                    | Key::KeyG
                                    | Key::KeyH
                                    | Key::KeyI
                                    | Key::KeyJ
                                    | Key::KeyK
                                    | Key::KeyL
                                    | Key::KeyM
                                    | Key::KeyN
                                    | Key::KeyO
                                    | Key::KeyP
                                    | Key::KeyQ
                                    | Key::KeyR
                                    | Key::KeyT
                                    | Key::KeyU
                                    | Key::KeyV
                                    | Key::KeyW
                                    | Key::KeyX
                                    | Key::KeyY
                                    | Key::KeyZ) => {
                                        if searching {
                                            let letter = match key {
                                                Key::KeyA => 'a',
                                                Key::KeyB => 'b',
                                                Key::KeyC => 'c',
                                                Key::KeyD => 'd',
                                                Key::KeyE => 'e',
                                                Key::KeyG => 'g',
                                                Key::KeyH => 'h',
                                                Key::KeyI => 'i',
                                                Key::KeyJ => 'j',
                                                Key::KeyK => 'k',
                                                Key::KeyL => 'l',
                                                Key::KeyM => 'm',
                                                Key::KeyN => 'n',
                                                Key::KeyO => 'o',
                                                Key::KeyP => 'p',
                                                Key::KeyQ => 'q',
                                                Key::KeyR => 'r',
                                                Key::KeyT => 't',
                                                Key::KeyU => 'u',
                                                Key::KeyW => 'w',
                                                Key::KeyX => 'x',
                                                Key::KeyY => 'y',
                                                Key::KeyZ => 'z',
                                                _ => '*',
                                            };
                                            let _ = state.push_search_char(letter);
                                            state::debug_file_log(&app_handle, &format!("search char {}", letter));
                                            emit_view(&app_handle, &state);
                                        }
                                    }
                                    Key::Num0 => {
                                        if searching {
                                            let _ = state.push_search_char('0');
                                        } else {
                                            state.jump(9);
                                        }
                                        emit_view(&app_handle, &state);
                                    }
                                    key @ (Key::Num1
                                    | Key::Num2
                                    | Key::Num3
                                    | Key::Num4
                                    | Key::Num5
                                    | Key::Num6
                                    | Key::Num7
                                    | Key::Num8
                                    | Key::Num9) => {
                                        let digit = match key {
                                            Key::Num1 => 1,
                                            Key::Num2 => 2,
                                            Key::Num3 => 3,
                                            Key::Num4 => 4,
                                            Key::Num5 => 5,
                                            Key::Num6 => 6,
                                            Key::Num7 => 7,
                                            Key::Num8 => 8,
                                            Key::Num9 => 9,
                                            _ => 0,
                                        };
                                        if searching {
                                            let _ = state.push_search_char(std::char::from_digit(digit, 10).unwrap());
                                        } else {
                                            state.jump(digit as usize - 1);
                                        }
                                        emit_view(&app_handle, &state);
                                    }
                                    _ => {}
                                }
                            }
                            EventType::KeyRelease(key) => {
                                log::debug!("rdev keyrelease: {key:?}");
                                if matches!(key, Key::ShiftLeft | Key::ShiftRight) {
                                    shift_held.store(false, Ordering::SeqCst);
                                    return;
                                }
                                if matches!(key, Key::ControlLeft | Key::ControlRight) {
                                    ctrl_held.store(false, Ordering::SeqCst);
                                    // fall through: this may also be the chord
                                    // release that triggers the paste
                                }
                                // The release key follows the CURRENT paste
                                // hotkey's modifier (a saved hotkey must take
                                // effect immediately).
                                let release_now = app_handle
                                    .state::<settings::Settings>()
                                    .hotkey
                                    .clone();
                                if matches_chord_modifier(&key, chord_release_key(&release_now)) {
                                    // Paste-on-release only when armed by the
                                    // main chord (walk-key releases must never paste)
                                    if !paste_armed.load(Ordering::SeqCst) {
                                        return;
                                    }
                                    paste_armed.store(false, Ordering::SeqCst);
                                    // Paste whenever the bezel is open — query the
                                    // window directly instead of trusting a flag
                                    // that only one code path updates. Throttle so
                                    // our own synthetic key events don't re-trigger.
                                    let now = std::time::Instant::now();
                                    let last = last_paste.lock().unwrap().clone();
                                    if last.map(|t| now.duration_since(t).as_millis() < 400).unwrap_or(false) {
                                        return;
                                    }
                                    let visible = app_handle
                                        .get_webview_window("main")
                                        .map(|window| window.is_visible().unwrap_or(false))
                                        .unwrap_or(false);
                                    let _ = visible;
                                    #[cfg(debug_assertions)]
                                    state::debug_file_log(
                                        &app_handle,
                                        &format!("release: chord modifier; bezel-visible={}", visible),
                                    );
                                    if visible {
                                        *last_paste.lock().unwrap() = Some(now);
                                        log::debug!("chord released with bezel open -> paste");
                                        if let Some(tx) = paste_tx.lock().unwrap().as_ref() {
                                            let _ = tx.send(());
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    };
                    // worker: one event at a time, outside the rdev callback
                    // (hook callbacks must never block — Windows silently
                    // removes a low-level hook on callback timeout)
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
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                *paste_tx.lock().unwrap() = Some(tx);

                std::thread::spawn(move || {
                    while rx.recv().is_ok() {
                        log::debug!("paste bridge triggered");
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
                                if let Some(window) = app_handle.get_webview_window("main") {
                                    let _ = window.hide();
                                }
                                write_selected_item(&app_handle, &item);
                                state::debug_file_log(
                                    &app_handle,
                                    &format!("bridge: clipboard write done, pasting: {:?}", (|| {
                                        #[cfg(target_os = "windows")]
                                        { restore_and_send_ctrl_v() }
                                        #[cfg(not(target_os = "windows"))]
                                        { simulate_paste() }
                                    })()),
                                );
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
                                if let Some(window) = app_handle.get_webview_window("main") {
                                    let _ = window.hide();
                                }
                            }
                        }
                        state.clear_search();
                    }
                });
            }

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
                    let mut errors = Vec::new();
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
                                let state: tauri::State<AppState> = app.state();
                                let current = app.state::<settings::Settings>();
                                let role = resolve_role(&fired, &current);
                                if role == 255u8 {
                                    return;
                                }
                                if let Some(window) = app.get_webview_window("main") {
                                    let visible = window.is_visible().unwrap_or(false);
                                    match role {
                                        1 => {
                                            // walk back — only pages an OPEN bezel
                                            if visible {
                                                state.step_back();
                                                emit_view(app, &state);
                                            }
                                        }
                                        2 => {
                                            // walk forward — only pages an OPEN bezel
                                            if visible {
                                                state.step_forward();
                                                emit_view(app, &state);
                                            }
                                        }
                                        0 => {
                                            // main chord: show the bezel; repeat presses cycle
                                            if visible {
                                                state.step_back();
                                                let _ = window.emit(STEP_EVENT, ());
                                                emit_view(app, &state);
                                            } else {
                                                #[cfg(target_os = "windows")]
                                                capture_foreground();
                                                let _ = window.emit(SHOW_EVENT, ());
                                                emit_view(app, &state);
                                                window.show().ok();
                                                // no set_focus: the bezel is an overlay; it
                                                // must never steal focus (dictation et al.)
                                                overlay_visible.store(true, Ordering::SeqCst);
                                                paste_armed.store(true, Ordering::SeqCst);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            })
                            .build(),
                    )?;
                    for (shortcut, _) in &shortcuts {
                        if let Err(e) = app.global_shortcut().register(shortcut.clone()) {
                            errors.push(format!("{:?}: {e}", shortcut));
                        }
                    }
                    errors
                };
                if register_errors.is_empty() {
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

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            state::get_view,
            settings::suspend_global_hotkeys,
            settings::resume_global_hotkeys,
            state::cancel_bezel,
            settings::get_settings,
            settings::update_settings,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ripcut application");
}

fn write_selected_item(app: &tauri::AppHandle<tauri::Wry>, item: &state::HistoryItem) {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    app.state::<state::AppState>()
        .mark_self_paste(&item.content);
    app.clipboard()
        .write_text(item.content.clone())
        .map_err(|e| {
            log::error!("failed to write clipboard: {e}");
        })
        .ok();
}
