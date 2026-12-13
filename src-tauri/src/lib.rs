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

mod capture;
mod clippings;
mod imagestore;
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
mod executor;
mod keyrouter;
mod paste;
mod platform;
mod selfpaste;
mod selftest;
mod settings;
mod shots;
mod state;
mod updates;
mod vk;

pub use keyrouter::{Action, Role};

#[cfg(target_os = "windows")]
use paste_win::capture_foreground;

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

#[cfg(target_os = "macos")]
use serde_json::json;

use executor::emit_view;

const VIEW_EVENT: &str = "view-updated";

/// Managed handle to the paste-bridge trigger channel; the focused bezel's
/// Enter (mac) sends through it.
pub struct PasteTx(pub Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>);

/// The managed key router: one core shared by every dispatch owner
/// (plugin shortcuts, wayland portal, daemon key stream). See keyrouter.rs.
pub struct RouterCell(pub Mutex<keyrouter::Core>);

/// Bridge between a fired global shortcut and the router.
fn shortcut_to_router(app: &tauri::AppHandle<tauri::Wry>, fired: &PluginShortcut) {
    let current = app.state::<settings::Settings>();
    let Some(role) = resolve_role(fired, &current) else {
        return;
    };
    executor::dispatch_role(app, role);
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

/// Bridge between the daemon key stream and the executor's key dispatch:
/// forwarder to executor::dispatch_key.
use executor::dispatch_key as handle_key_event;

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
        settings::parse_hotkey(desc)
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

/// Extracts setup work out of `run()`: each application startup concern gets
/// one focused function, called by `setup_app` in the original order.
fn setup_app(
    app: &mut tauri::App,
    paste_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>,
    event_rx: std::sync::mpsc::Receiver<keyhook::KeyEvent>,
) -> tauri::Result<()> {
    let app_handle = app.handle().clone();
    app.manage(PasteTx(paste_tx.clone()));

    e2e_watch_release(app);

    // Settings: loaded before anything they configure
    let settings = load_settings(app);

    ensure_accessibility(&app_handle);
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

    log::info!(
        "settings loaded: hotkey={:?} history-limit={}",
        settings.hotkey,
        settings.history_limit
    );

    configure_state(app, &settings);

    // Daemon/hook key stream -> the key router.
    spawn_key_router(app_handle.clone(), event_rx);

    // Paste bridge: on chord release, write the selected item and paste it.
    spawn_paste_bridge(app, &paste_tx);

    // Global shortcuts: main chord (show/cycle), walk-back, walk-forward
    let register_errors = register_global_shortcuts(app, &settings, status_cell)?;
    if register_errors.is_empty() {
        #[cfg(target_os = "linux")]
        if platform::linux::session_is_wayland() {
            log::info!(
                "wayland: shortcuts delegated to the portal (main={:?} prev={:?} next={:?})",
                settings.hotkey,
                settings.hotkey_prev,
                settings.hotkey_next
            );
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

    // Tray: show / clear / quit
    build_tray(app)?;

    configure_windows(app, &settings);

    // Start the clipboard watcher once the window exists
    std::thread::spawn(move || {
        capture::run(app_handle, VIEW_EVENT);
    });

    // Marketing/release-report screenshots: real windows, committed
    // to the repo, refreshed by every full test run.
    if shots_mode_requested() {
        shots::run_shots(app.handle().clone());
    }

    Ok(())
}

#[cfg(target_os = "macos")]
fn e2e_watch_release(app: &tauri::App) {
    if !std::env::args().any(|a| a == "--e2e-watch-release") {
        return;
    }
    // macOS CI-only e2e release dispatch: the chord-release stream
    // (keyhook tap) never hears synthetic keyboard events, so the
    // e2e driver fires the release by touching
    // <config_dir>/e2e-release. This mirrors the RequestPaste action
    // handler exactly (disarm router core, trigger the paste bridge)
    // — the same dispatch a physical chord release produces — gated
    // behind the explicit flag; never active without it.
    let app_handle = app.handle().clone();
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
                crate::executor::request_paste(&app_handle);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
    }
}

#[cfg(not(target_os = "macos"))]
fn e2e_watch_release(_app: &tauri::App) {}

/// Loads settings from disk, rewriting the file with any defaults the load
/// filled in, and validates the hotkey description parses.
fn load_settings(app: &tauri::App) -> settings::Settings {
    let app_handle = app.handle().clone();
    let settings_path = settings::settings_path(&app_handle);
    let settings = settings_path
        .as_ref()
        .map(settings::Settings::load)
        .unwrap_or_default();
    if let Some(path) = settings_path.clone() {
        settings.save(&path);
    }

    let _shortcut = settings::parse_hotkey(&settings.hotkey);
    settings
}

/// Logs the macOS Accessibility trust state. The grant is raised via System
/// Settings (+ > /Applications/RipCut.app). The in-process
/// AXIsProcessTrustedWithOptions prompt crashes inside
/// HIServices/objc in this Tauri context — don't call it.
#[cfg(target_os = "macos")]
fn ensure_accessibility(app_handle: &tauri::AppHandle<tauri::Wry>) {
    let trusted = unsafe { AXIsProcessTrusted() };
    state::debug_file_log(app_handle, &format!("setup: trusted={trusted}"));
    if !trusted {
        log::warn!("not Accessibility-trusted; keyboard events will be dropped until granted");
    }
}

#[cfg(not(target_os = "macos"))]
fn ensure_accessibility(_app_handle: &tauri::AppHandle<tauri::Wry>) {}

/// True when the process was started in shots mode.
fn shots_mode_requested() -> bool {
    std::env::args().any(|arg| arg == "--shots" || arg.starts_with("--shots="))
}

/// State wiring: history limit, paths, persistence.
fn configure_state(app: &tauri::App, settings: &settings::Settings) {
    let app_handle = app.handle().clone();
    let state: tauri::State<AppState> = app.state();
    state.set_limits(settings.history_limit);
    let shots_mode = shots_mode_requested();
    // Shots mode runs on deterministic sample content only: real
    // stores stay untouched (nothing is loaded or persisted).
    let persist_path = if shots_mode {
        None
    } else {
        settings::stores_path(&app_handle)
    };
    state.configure(state::AppStatePaths {
        persist_path: persist_path.clone(),
        save_dir: Some(settings::clipping_dir()),
        images_dir: settings::images_path(&app_handle),
    });
    if !shots_mode && persist_path.is_some() {
        state.load_persisted();
    }
}

/// Moves hook/daemon key events into the router in a worker thread; a panic
/// in one dispatch never kills the stream.
fn spawn_key_router(
    app_handle: tauri::AppHandle<tauri::Wry>,
    event_rx: std::sync::mpsc::Receiver<keyhook::KeyEvent>,
) {
    // Every dispatch decision lives in keyrouter::Core; this adapter
    // translates the raw virtual key and snapshots the real window/search
    // state per event (the router gates on real window state, not a flag).
    std::thread::spawn(move || {
        while let Ok(event) = event_rx.recv() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handle_key_event(&app_handle, event);
            }));
        }
    });
}

/// Arms the paste bridge: stores the trigger sender for `PasteTx` and pastes
/// the selected item on every trigger.
fn spawn_paste_bridge(
    app: &tauri::App,
    paste_tx: &Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>,
) {
    let app_handle = app.handle().clone();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    *paste_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);

    std::thread::spawn(move || {
        while rx.recv().is_ok() {
            log::debug!("paste bridge triggered");
            // The exactly-one-paste invariant lives in the router
            // core: it consumes the paste-arm before emitting
            // RequestPaste, so a chord release right after an
            // Enter paste sends nothing.
            let state: tauri::State<AppState> = app_handle.state();
            crate::paste::run_paste(&app_handle, state.selected_item());
        }
    });
}

/// Installs the global-shortcut plugin and registers the given shortcuts,
/// returning one error entry per registration failure.
fn register_shortcut_plugin(
    app: &tauri::App,
    shortcuts: &[PluginShortcut],
) -> tauri::Result<Vec<String>> {
    app.handle().plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(move |app, fired, event| {
                log::debug!("shortcut handler fired: {fired:?} {event:?}");
                if event.state() != tauri_plugin_global_shortcut::ShortcutState::Pressed {
                    return;
                }
                shortcut_to_router(app, fired);
            })
            .build(),
    )?;
    let mut errors = Vec::new();
    for shortcut in shortcuts {
        if let Err(e) = app.global_shortcut().register(*shortcut) {
            errors.push(format!("{shortcut:?}: {e}"));
        }
    }
    Ok(errors)
}

fn parse_role_shortcuts(settings: &settings::Settings) -> Vec<PluginShortcut> {
    [
        &settings.hotkey,
        &settings.hotkey_prev,
        &settings.hotkey_next,
    ]
    .iter()
    .filter_map(|desc| settings::parse_hotkey(desc))
    .collect()
}

fn register_global_shortcuts(
    app: &tauri::App,
    settings: &settings::Settings,
    status_cell: platform::StatusCell,
) -> tauri::Result<Vec<String>> {
    let _ = &status_cell;
    let shortcuts: Vec<PluginShortcut> = parse_role_shortcuts(settings);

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
            app.handle().clone(),
            (
                settings.hotkey.clone(),
                settings.hotkey_prev.clone(),
                settings.hotkey_next.clone(),
            ),
            status_cell.clone(),
        );
        return Ok(Vec::new());
    }

    // Windows: the daemon LL-hook stream sees every key, but
    // it only acts while the bezel is open. Reintroducing the
    // global-shortcut plugin gives the bezel its opener; the
    // handler skips while the bezel is visible so each key is
    // dispatched exactly once (daemon owns the visible state;
    // shortcuts own the closed state).
    register_shortcut_plugin(app, &shortcuts)
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_item = MenuItemBuilder::with_id("show", "Show RipCut").build(app)?;
    let settings_item = MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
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

    let default_icon = app
        .default_window_icon()
        .expect("window icon missing from bundle");
    let _tray = TrayIconBuilder::new()
        .icon(default_icon.clone())
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("RipCut")
        .on_menu_event(|app, event| {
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
    Ok(())
}

/// Window behavior: the bezel is always re-centered (fixed overlay like
/// Flycut's, not a movable window), close means hide (the app lives in the
/// tray), and the user's start-minimized preference decides initial
/// visibility.
fn configure_windows(app: &tauri::App, settings: &settings::Settings) {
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
}

pub fn run() {
    install_panic_logging(); // Accessibility helper: report trust for THIS binary and exit.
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
    if let Ok(hook_rx) = keyhook::install() {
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
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::LogDir {
                        file_name: Some("ripcut".into()),
                    }),
                ])
                .build(),
        )
        .setup(move |app| Ok(setup_app(app, paste_tx, event_rx)?))
        .invoke_handler(tauri::generate_handler![
            state::get_view,
            settings::suspend_global_hotkeys,
            settings::resume_global_hotkeys,
            executor::cancel_bezel,
            executor::bezel_step,
            executor::bezel_jump,
            executor::bezel_search_toggle,
            executor::bezel_search_char,
            executor::bezel_search_back,
            executor::paste_selected,
            platform::platform_status,
            settings::get_settings,
            settings::update_settings,
            updates::check_update,
            updates::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ripcut application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri_plugin_global_shortcut::{Code, Modifiers};

    fn settings_with(hotkey: &str, prev: &str, next: &str) -> settings::Settings {
        settings::Settings {
            hotkey: hotkey.to_string(),
            hotkey_prev: prev.to_string(),
            hotkey_next: next.to_string(),
            ..settings::Settings::default()
        }
    }

    fn role_keys(parsed: &[PluginShortcut]) -> Vec<(Code, Modifiers)> {
        parsed.iter().map(|s| (s.key, s.mods)).collect()
    }

    // 0=main, 1=prev, 2=next. Every parseable description keeps its slot in
    // declared order; unparseable descriptions drop out of the list instead
    // of failing registration for the others.
    #[test]
    fn role_shortcuts_parse_in_declared_order() {
        let s = settings_with("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
        let parsed = parse_role_shortcuts(&s);
        assert_eq!(parsed.len(), 3);
        let mods_v = Modifiers::CONTROL | Modifiers::ALT;
        let mods_lr = Modifiers::CONTROL | Modifiers::SHIFT;
        assert_eq!(
            role_keys(&parsed),
            vec![
                (Code::KeyV, mods_v),
                (Code::ArrowLeft, mods_lr),
                (Code::ArrowRight, mods_lr),
            ]
        );
    }

    #[test]
    fn unparseable_hotkey_drops_its_role_and_keeps_the_rest() {
        let s = settings_with("Ctrl+Alt+V", "not-a-hotkey", "Ctrl+Shift+Right");
        let parsed = parse_role_shortcuts(&s);
        assert_eq!(parsed.len(), 2);
        let mods_lr = Modifiers::CONTROL | Modifiers::SHIFT;
        assert_eq!(
            role_keys(&parsed),
            vec![(Code::KeyV, Modifiers::CONTROL | Modifiers::ALT), (Code::ArrowRight, mods_lr)]
        );
    }
}
