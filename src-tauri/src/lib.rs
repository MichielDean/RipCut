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
mod keyrouter;
mod platform;
mod selftest;
mod settings;
mod shots;
mod state;
mod updates;

pub use keyrouter::{Action, Role};

#[cfg(target_os = "windows")]
use paste_win::{capture_foreground, restore_and_send_ctrl_v};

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

use settings::Settings;
use state::AppState;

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
/// Enter (mac) sends through it.
pub struct PasteTx(pub Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>);

/// The managed key router: one core shared by every dispatch owner
/// (plugin shortcuts, wayland portal, daemon key stream). See keyrouter.rs.
pub struct RouterCell(pub Mutex<keyrouter::Core>);

/// What the executor does with router-emitted actions. Deliberately thin:
/// all state decisions live in the router core.
pub(crate) fn execute_actions(app: &tauri::AppHandle<tauri::Wry>, actions: &[keyrouter::Action]) {
    use tauri::Manager;

    if actions.is_empty() {
        return;
    }
    let state = app.state::<AppState>();
    for action in actions {
        match action {
            keyrouter::Action::OpenBezel => {
                if let Some(window) = app.get_webview_window("main") {
                    #[cfg(target_os = "windows")]
                    crate::capture_foreground();
                    let _ = window.emit(SHOW_EVENT, ());
                    emit_view(app, &state);
                    window.show().ok();
                    #[cfg(target_os = "macos")]
                    window.set_focus().ok();
                    // Linux bezel keys live in the webview (Flycut model):
                    // the bezel must take focus so the webview's key
                    // handlers drive digits/arrows/Enter — there is no
                    // global hook on Linux.
                    #[cfg(target_os = "linux")]
                    window.set_focus().ok();
                }
            }
            keyrouter::Action::Cycle => {
                if let Some(window) = app.get_webview_window("main") {
                    state.step_back();
                    let _ = window.emit(STEP_EVENT, ());
                    emit_view(app, &state);
                }
            }
            keyrouter::Action::HideBezel => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }
            keyrouter::Action::EmitView => emit_view(app, &state),
            keyrouter::Action::RequestPaste => {
                // The paste-arm invariant lives at the paste seam: every
                // paste trigger disarms the router core, so a new paste
                // entry point cannot resurrect double-paste (ADR 0001).
                app.state::<RouterCell>()
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .disarm();
                let paste_tx = app.state::<PasteTx>().0.clone();
                let tx = paste_tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
                match tx {
                    Some(tx) => {
                        let _ = tx.send(());
                    }
                    None => log::warn!("paste bridge trigger unavailable; paste dropped"),
                }
            }
            keyrouter::Action::ToggleSearch => {
                let _ = state.toggle_search();
            }
            keyrouter::Action::ClearSearch => {
                let _ = state.clear_search();
            }
            keyrouter::Action::PushSearch(c) => {
                let _ = state.push_search_char(*c);
            }
            keyrouter::Action::PopSearch => {
                let _ = state.pop_search_char();
            }
            keyrouter::Action::StepBack => state.step_back(),
            keyrouter::Action::StepForward => state.step_forward(),
            keyrouter::Action::Jump(n) => state.jump(*n),
            keyrouter::Action::Favorite => {
                let _ = state.favorite_selected();
            }
            keyrouter::Action::Save { with_shift } => {
                match state.save_selected_to_file(*with_shift) {
                    Some(path) => log::info!("clipping saved: {}", path.display()),
                    None => log::error!("clipping save failed"),
                }
            }
            keyrouter::Action::ToggleStore => {
                let _ = state.toggle_store();
            }
        }
    }
}

/// Whether the configured chord is a ctrl-flavoured chord: the ctrl keyup
/// falls through as the chord release only then.
fn chord_uses_ctrl(settings: &settings::Settings) -> bool {
    settings
        .hotkey
        .to_lowercase()
        .split('+')
        .any(|t| matches!(t.trim(), "ctrl" | "control" | "cmd" | "command"))
}

/// Bridge between a fired global shortcut and the router. The Windows
/// skip-while-visible rule for shortcut-sourced roles lives in the router
/// core (ShortcutPolicy), not here.
fn shortcut_to_router(app: &tauri::AppHandle<tauri::Wry>, fired: &PluginShortcut) {
    let current = app.state::<settings::Settings>();
    let Some(role) = resolve_role(fired, &current) else {
        return;
    };
    drop(current);
    let bezel_visible = app
        .get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false))
        .unwrap_or(false);
    let actions = {
        let router = app.state::<RouterCell>();
        let mut core = router.0.lock().unwrap_or_else(|e| e.into_inner());
        core.role(role, bezel_visible)
    };
    // Execute with the core lock released: the executor touches the window
    // event loop and must not serialize behind (or under) the router lock.
    execute_actions(app, &actions);
}

/// Adapter: daemon/hook stream event → router input. The vk modules are
/// identical across platforms, so one mapping serves all.
fn key_from_vk(vk: u32) -> Option<keyrouter::Key> {
    use keyhook::vk;
    Some(match vk {
        vk::ESC => keyrouter::Key::Esc,
        vk::TAB => keyrouter::Key::Tab,
        vk::RETURN => keyrouter::Key::Return,
        vk::BACKSPACE => keyrouter::Key::Backspace,
        vk::SPACE => keyrouter::Key::Space,
        vk::LEFT => keyrouter::Key::Left,
        vk::UP => keyrouter::Key::Up,
        vk::RIGHT => keyrouter::Key::Right,
        vk::DOWN => keyrouter::Key::Down,
        vk::SHIFT_L | vk::SHIFT_R => keyrouter::Key::Modifier(keyrouter::Modifier::Shift),
        vk::CTRL_L | vk::CTRL_R => keyrouter::Key::Modifier(keyrouter::Modifier::Ctrl),
        // Windows virtual-key codes; stable across every vk module.
        0xA4 | 0xA5 | vk::LWIN => keyrouter::Key::Modifier(keyrouter::Modifier::Other),
        _ => {
            use keyrouter::Key;
            if let Some(letter) = vk::letter(vk) {
                Key::Letter(letter)
            } else if let Some(digit) = vk::digit(vk) {
                Key::Digit(digit)
            } else {
                return None;
            }
        }
    })
}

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

/// Bridge between the daemon key stream and the router: translate the raw
/// event, snapshot the real window/search state, run the core, execute.
fn handle_key_event(app: &tauri::AppHandle<tauri::Wry>, event: keyhook::KeyEvent) {
    let keyhook::KeyEvent { is_press, vk } = event;
    #[cfg(debug_assertions)]
    state::debug_file_log(
        app,
        &format!("keypress event: press={} vk={vk:#06x}", is_press),
    );

    let Some(code) = key_from_vk(vk) else {
        return;
    };
    let bezel_visible = app
        .get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false))
        .unwrap_or(false);
    let searching = bezel_visible && app.state::<AppState>().view().searching;
    let actions = {
        let router = app.state::<RouterCell>();
        let mut core = router.0.lock().unwrap_or_else(|e| e.into_inner());
        // The chord uses-ctrl fact is a run-time settings value; refresh it
        // before the ctrl-up event that would consult it.
        if matches!(code, keyrouter::Key::Modifier(keyrouter::Modifier::Ctrl)) && !is_press {
            core.set_chord_uses_ctrl(chord_uses_ctrl(&app.state::<settings::Settings>()));
        }
        core.key(keyrouter::KeyInput {
            code,
            is_press,
            bezel_visible,
            searching,
        })
    };
    // Execute with the core lock released: the executor touches the window
    // event loop and must not serialize behind (or under) the router lock.
    execute_actions(app, &actions);
}

use tauri_plugin_global_shortcut::Shortcut as PluginShortcut;

/// Role resolution shared by the shortcut handler and the self-test: maps a
/// fired shortcut to its Role using current settings.
pub fn resolve_role(
    fired: &PluginShortcut,
    settings: &settings::Settings,
) -> Option<keyrouter::Role> {
    [
        (settings.hotkey.as_str(), keyrouter::Role::Main),
        (settings.hotkey_prev.as_str(), keyrouter::Role::Prev),
        (settings.hotkey_next.as_str(), keyrouter::Role::Next),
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
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(file, "{}", message.trim());
            }
        }
    }));
}

pub fn run() {
    install_panic_logging();
    // Accessibility helper: report trust for THIS binary and exit.
    #[cfg(target_os = "macos")]
    if std::env::args().any(|arg| arg == "--trusted") {
        let trusted = unsafe { AXIsProcessTrusted() };
        println!("trusted={}", trusted);
        std::process::exit(0);
    }
    // Shows the console Accessibility prompt ("RipCut would like to control
    // this computer") — the one grant a fresh build cannot do without a
    // single human Allow click on the Mac.
    #[cfg(target_os = "macos")]
    if std::env::args().any(|arg| arg == "--accessibility-prompt") {
        keyhook::accessibility_prompt();
        std::process::exit(0);
    }
    // SSH-testable integration mode: no GUI, no display required.
    if std::env::args().any(|arg| arg == "--selftest") {
        std::process::exit(selftest::run_selftest());
    }
    // Keyboard hook installs before Tauri machinery. Daemon mode (default):
    // a helper process owns the WH_KEYBOARD_LL hook and streams events to
    // the worker — the in-process hook's message queue never receives hook
    // notifications in this app (measured against the in-process path);
    // RIPCT_INAPP_HOOK=1 selects the in-process A/B path instead.
    let (event_tx, event_rx) = std::sync::mpsc::channel::<keyhook::KeyEvent>();
    if let Some(hook_rx) = keyhook::install().ok() {
        std::thread::spawn(move || {
            for event in hook_rx {
                let _ = event_tx.send(event);
            }
        });
    }
    let paste_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>> = Arc::new(Mutex::new(None));
    // Flags replaced by the router core: bezel-visible and paste-arm state
    // live inside keyrouter::Core behind its interface (ADR 0001).
    let router = RouterCell(Mutex::new(keyrouter::Core::new(
        true,
        #[cfg(target_os = "windows")]
        keyrouter::ShortcutPolicy::SkipWhenVisible,
        #[cfg(not(target_os = "windows"))]
        keyrouter::ShortcutPolicy::Always,
    )));

    tauri::Builder::default()
        .manage(router)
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

            // macOS CI-only e2e release dispatch: the chord-release stream
            // (keyhook tap) never hears synthetic keyboard events, so the
            // e2e driver fires the release by touching
            // <config_dir>/e2e-release. This mirrors the RequestPaste action
            // handler exactly (disarm router core, trigger the paste bridge)
            // — the same dispatch a physical chord release produces — gated
            // behind the explicit flag; never active without it.
            #[cfg(target_os = "macos")]
            if std::env::args().any(|a| a == "--e2e-watch-release") {
                use std::time::Duration;
                use tauri::Manager;
                let app_handle = app_handle.clone();
                let trigger = app
                    .path()
                    .app_config_dir()
                    .ok()
                    .map(|d| d.join("e2e-release"));
                if let Some(trigger) = trigger {
                    let _ = std::fs::remove_file(&trigger);
                    std::thread::spawn(move || loop {
                        if trigger.exists() {
                            let _ = std::fs::remove_file(&trigger);
                            state::debug_file_log(&app_handle, "e2e release dispatch");
                            app_handle
                                .state::<RouterCell>()
                                .0
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .disarm();
                            let paste_tx = app_handle.state::<PasteTx>().0.clone();
                            let tx = paste_tx
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone();
                            match tx {
                                Some(tx) => {
                                    let _ = tx.send(());
                                }
                                None => log::warn!("paste bridge trigger unavailable; paste dropped"),
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    });
                }
            }

            // Settings: loaded before anything they configure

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

            // Daemon/hook key stream -> the key router. Every dispatch
            // decision lives in keyrouter::Core; this adapter translates the
            // raw virtual key and snapshots the real window/search state per
            // event (the router gates on real window state, not a flag).
            std::thread::spawn({
                let app_handle = app_handle.clone();
                move || {
                    while let Ok(event) = event_rx.recv() {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            handle_key_event(&app_handle, event);
                        }));
                    }
                }
            });
            // Paste bridge: on chord release, write the selected item and paste it.
            {
                let app_handle = app_handle.clone();
                let status_cell = status_cell.clone();
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                *paste_tx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(tx);

                std::thread::spawn({
                    move || {
                    while rx.recv().is_ok() {
                        log::debug!("paste bridge triggered");
                        // The exactly-one-paste invariant lives in the router
                        // core: it consumes the paste-arm before emitting
                        // RequestPaste, so a chord release right after an
                        // Enter paste sends nothing.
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
                                    shortcut_to_router(app, &fired);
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
                                    shortcut_to_router(app, &fired);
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
                                    shortcut_to_router(app, &fired);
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
