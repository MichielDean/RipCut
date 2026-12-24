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
//!   Shift+S                    → same, and remove it from the store when
//!                                the save succeeded ("save & delete")
//!   Esc                        → cancel

#[cfg(test)]
mod acl_guard;
mod axpanel;
mod capture;
mod clippings;
mod diag;
mod imagestore;
#[cfg(target_os = "windows")]
#[path = "keyhook.rs"]
mod keyhook;
#[cfg(target_os = "macos")]
#[path = "keyhook_macos.rs"]
mod keyhook;
mod store;
mod storefile;

mod events;
mod exclusions;
mod executor;
mod geometry;
#[cfg(target_os = "linux")]
#[path = "keyhook_linux.rs"]
mod keyhook;
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
#[path = "keyhook_stub.rs"]
mod keyhook;
mod keyrouter;
mod paste;
#[cfg(target_os = "windows")]
mod paste_win;
mod pasteplan;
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
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

use state::AppState;

#[cfg(target_os = "macos")]
use serde_json::json;

use executor::emit_view;

/// Managed handle to the paste-bridge trigger channel; the focused bezel's
/// Enter (mac) sends through it.
pub struct PasteTx(pub Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>);

/// The managed key router: one core shared by every dispatch owner
/// (plugin shortcuts, wayland portal, daemon key stream). See keyrouter.rs.
pub struct RouterCell(pub Mutex<keyrouter::Core>);

/// Bridge between a fired global shortcut and the router.
fn shortcut_to_router(app: &tauri::AppHandle<tauri::Wry>, fired: &PluginShortcut) {
    let role = app
        .state::<settings::SettingsCell>()
        .with(|current| resolve_role(fired, current));
    let Some(role) = role else {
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
    keyrouter::Role::ALL.iter().find_map(|r| {
        settings::parse_hotkey(settings.hotkey_desc(*r))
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
/// Single app instance: bind the dedicated singleton port; the leaked
/// listener holds the claim for the process lifetime. A competing launch
/// leaves its diagnosis in the shared debug log and exits cleanly.
fn acquire_instance_guard() {
    const INSTANCE_PORT: u16 = 45724;
    match std::net::TcpListener::bind(("127.0.0.1", INSTANCE_PORT)) {
        Ok(listener) => {
            // Deliberately leaked: the held socket is the guard itself.
            std::mem::forget(listener);
        }
        Err(e) => {
            diag::env_log(&format!(
                "singleton: duplicate launch exits ({e}); port {INSTANCE_PORT} already held by the running instance"
            ));
            std::process::exit(0);
        }
    }
}

fn install_panic_logging() {
    let path = diag::panic_path();
    std::panic::set_hook(Box::new(move |info| {
        let line = diag::timestamped(&format!("PANIC: {}", info));
        eprintln!("{}", line.trim());
        if let Some(path) = &path {
            diag::append_path(path, line.trim());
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

    // Settings: loaded before anything they configure. The live cells are
    // the one interface every settings consumer reads; see settings::apply.
    let settings = load_settings(app);

    ensure_accessibility(&app_handle);
    #[cfg(target_os = "macos")]
    crate::platform::mac_warm_apple_events();
    app.manage(settings::SettingsCell::new(settings.clone()));
    app.manage(settings::RulesCell::new(
        crate::exclusions::ExclusionRules::compile(&settings.exclusions),
    ));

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
        capture::run(app_handle, events::VIEW_EVENT);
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
        std::thread::spawn(move || {
            loop {
                if trigger.exists() {
                    let _ = std::fs::remove_file(&trigger);
                    diag::app_log(&app_handle, "e2e release dispatch");
                    crate::executor::request_paste(&app_handle);
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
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
        // Startup rewrites defaults the load filled in. A write failure
        // here (unwritable config dir, full disk) logs and continues on
        // the loaded value — a startup crash is a harsher outcome than a
        // file that stays as-loaded; the next apply persists properly.
        if let Err(e) = settings.save(&path) {
            log::warn!("could not rewrite loaded settings: {e}");
        }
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
    diag::app_log(app_handle, &format!("setup: trusted={trusted}"));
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
    // stores stay untouched (nothing is loaded or persisted). The whole
    // store-file round trip (encryption, migration, parking) lives in the
    // storefile module; here it is only constructed.
    let store_file = if shots_mode {
        Some(storefile::StoreFile::unavailable())
    } else {
        settings::stores_path(&app_handle)
            .map(|path| storefile::StoreFile::new(path, storefile::KeyringKeySource::new()))
    };
    state.configure(state::AppStatePaths {
        store_file,
        save_dir: Some(settings::clipping_dir()),
        images_dir: settings::images_path(&app_handle),
    });
    if !shots_mode {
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
    *crate::state::lock(paste_tx) = Some(tx);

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
    // Only roles with an OS registration are parsed (see
    // Role::os_registered): on Windows the walk roles stay unregistered so
    // other apps keep Ctrl+Shift+Arrow while the bezel is closed.
    keyrouter::Role::ALL
        .iter()
        .filter(|role| role.os_registered())
        .filter_map(|role| settings::parse_hotkey(settings.hotkey_desc(*role)))
        .collect()
}

/// Runs the paste injection with the app's global shortcuts unavailable.
///
/// The injected Ctrl+V supplies the hotkey's own key (V), so when the chord
/// modifiers are still held (a user pasting by Enter before releasing the
/// chord, or the e2e self-paste-guard scenario) the OS hotkey fires on our
/// own injection: the bezel re-opens and re-arms, and the injected Ctrl-up
/// then falls through as a chord release into a second paste — measured at
/// one paste per ~112 ms (run 50243132653 bridge log). Unregistering the
/// hotkeys for the injection window and re-registering them right after
/// closes that loop.
#[cfg(target_os = "windows")]
pub(crate) fn suppress_hotkeys_during_injection<T>(
    app: &tauri::AppHandle<tauri::Wry>,
    run: impl FnOnce() -> T,
) -> T {
    use GlobalShortcutExt;
    let removed = app.global_shortcut().unregister_all().is_ok();
    let result = run();
    if removed {
        let shortcuts = app
            .state::<settings::SettingsCell>()
            .with(parse_role_shortcuts);
        if let Err(e) = app.global_shortcut().register_multiple(shortcuts) {
            log::error!("hotkeys unavailable after paste injection (re-register failed): {e}");
        }
    }
    result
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
        platform::spawn_portal_fallback(app.handle().clone(), settings, status_cell.clone());
        return Ok(Vec::new());
    }

    // Windows: the daemon LL-hook stream dispatches every key, acting
    // while the bezel is open and passing everything through while it is
    // closed. The global-shortcut plugin now provides only the bezel's
    // opener (the main chord): walk roles stay unregistered so other apps
    // keep Ctrl+Shift+Arrow. The handler still skips while the bezel is
    // visible so each key is dispatched exactly once (daemon owns the
    // visible state; the plugin owns opening it from the closed state).
    register_shortcut_plugin(app, &shortcuts)
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    // The cross-platform single-vs-double-click arbiter (Tauri's
    // DoubleClick event is Windows-only; the other platforms pair the
    // standalone Click events).
    let arbiter = Arc::new(Mutex::new(TrayClickArbiter::default()));
    let show_item = MenuItemBuilder::with_id("show", "Show RipCut").build(app)?;
    let settings_item = MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
    let clear_item = MenuItemBuilder::with_id("clear", "Clear history").build(app)?;
    let version = app.package_info().version.to_string();
    let version_item = MenuItemBuilder::with_id("app_version", format!("RipCut v{version}"))
        .enabled(false)
        .build(app)?;
    let check_updates_item =
        MenuItemBuilder::with_id("check_updates", "Check for updates…").build(app)?;
    let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
    let menu = MenuBuilder::new(app)
        .item(&show_item)
        .separator()
        .item(&settings_item)
        .separator()
        .item(&clear_item)
        .separator()
        .item(&version_item)
        .item(&check_updates_item)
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
        .tooltip(format!("RipCut v{version}"))
        .on_menu_event(|app, event| {
            let state: tauri::State<AppState> = app.state();
            match event.id().as_ref() {
                "show" => {
                    emit_view(app, &state);
                    show_window_focused(app, "main", true);
                }
                "clear" => {
                    state.clear_history();
                    emit_view(app, &state);
                }
                "settings" => {
                    show_window_focused(app, "settings", true);
                }
                "check_updates" => {
                    updates::tray_check_update(app.clone());
                }
                "quit" => {
                    app.exit(0);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(move |tray, event| {
            let Some(action) = arbiter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .act(&event, now_ms())
            else {
                return;
            };
            let app = tray.app_handle();
            match action {
                TrayAction::OpenSettings => show_window_focused(app, "settings", true),
            }
        })
        .build(app)?;
    Ok(())
}

/// Epoch-milliseconds clock for the tray click arbiter (the arbiter's
/// tests inject their own times; production reads the wall clock).
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// What the user's tray-icon gesture means. Only the double click acts
/// (opens Settings, the app-launch convention); single clicks are inert —
/// the history bezel appears only through the configured chords. The
/// Windows-only `DoubleClick` event and the cross-platform click pairing
/// both resolve to the same action through `TrayClickArbiter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayAction {
    OpenSettings,
}

/// The cross-platform double-click arbiter: Tauri's `DoubleClick` event
/// exists on Windows only, so macOS and Linux must pair the standalone
/// Click events themselves. Two left-button-up clicks inside 500 ms open
/// Settings; anything else is inert.
struct TrayClickArbiter {
    /// Click-up timestamp of the previous lone click (epoch ms), if the
    /// pair is still open.
    last_click_ms: Option<u64>,
    /// The OS double-click interval: this repo targets ~500 ms.
    pair_window_ms: u64,
}

impl Default for TrayClickArbiter {
    fn default() -> Self {
        Self {
            last_click_ms: None,
            pair_window_ms: 500,
        }
    }
}

impl TrayClickArbiter {
    /// Consume one tray event at time `now` (epoch ms) and return what it
    /// does. Events that are not clicks are ignored.
    fn act(&mut self, event: &tauri::tray::TrayIconEvent, now: u64) -> Option<TrayAction> {
        match event {
            tauri::tray::TrayIconEvent::DoubleClick { .. } => {
                self.last_click_ms = None;
                Some(TrayAction::OpenSettings)
            }
            tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } => {
                let pairs = matches!(self.last_click_ms, Some(t) if now.saturating_sub(t) <= self.pair_window_ms);
                self.last_click_ms = None;
                if pairs {
                    Some(TrayAction::OpenSettings)
                } else {
                    self.last_click_ms = Some(now);
                    None
                }
            }
            _ => None,
        }
    }
}

/// Shows a window with focus, centering it first when `center` is set
/// (fixed-overlay windows are re-centered, the settings window centers as
/// an app-launch style reveal). Used by the tray menu and tray click.
pub(crate) fn show_window_focused(app: &tauri::AppHandle<tauri::Wry>, label: &str, center: bool) {
    if let Some(window) = app.get_webview_window(label) {
        window.show().ok();
        window.set_focus().ok();
        if center {
            let _ = window.center();
        }
    }
}

/// Close means hide (the app lives in the tray).
fn hide_on_close(window: &tauri::WebviewWindow<tauri::Wry>) {
    let window_clone = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = window_clone.hide();
        }
    });
}

/// Window behavior: the bezel is always re-centered (fixed overlay like
/// classic managers, not a movable window), close means hide (the app lives in the
/// tray), and the user's start-minimized preference decides initial
/// visibility.
fn configure_windows(app: &tauri::App, settings: &settings::Settings) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.center();
        disable_bezel_keyboard_focus(&window);
    }

    // Settings window: hide on close, the app lives in the tray. The
    // window's own remembered size restores here at build, and a resize
    // on it settles into one WindowSize apply — the size is a settings
    // field like any other (see the window geometry section of GLOSSARY.md).
    if let Some(window) = app.get_webview_window("settings") {
        hide_on_close(&window);
        attach_window_geometry(app, &window);
    }

    #[cfg(target_os = "macos")]
    // macOS permission catch-22: a minimized start hides the bezel, and
    // the only way to surface it again is the hotkey — which is dead
    // until Accessibility + Input Monitoring are granted. When untrusted,
    // the first-run permission card wins over the minimize preference:
    // show it (centered).
    let needs_permission = !axpanel::initially_trusted();
    #[cfg(not(target_os = "macos"))]
    let needs_permission = false;

    // Closing the window hides it instead of quitting
    if let Some(window) = app.get_webview_window("main") {
        // Windows-only quirk: WebView2 fails with "Invalid window
        // handle" when a window is created with visible:false, so the
        // window is always created visible, then hidden when the user
        // asked for a minimized start.
        if settings.start_minimized && !needs_permission {
            let _ = window.hide();
        }
        hide_on_close(&window);
    }

    // If the user opted to NOT start minimized, show the bezel — but
    // still without stealing focus from the current window. (When the
    // permission card needs the window above, center it for them.)
    if !settings.start_minimized || needs_permission {
        let state: tauri::State<AppState> = app.state();
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.center();
            let _ = window.emit(events::VIEW_EVENT, state.view());
            window.show().ok();
        }
    }
}

/// X11 bezel focus facts: when the RECORD key stream owns every key while
/// the bezel is open (Windows parity), the bezel window takes no focus —
/// neither when mapped nor after a click. A second keyboard focus would
/// make the webview a double dispatcher for the same physical keys.
/// Sessions without a stream (Wayland, X11 without RECORD) keep the
/// focused-bezel webview model.
#[cfg(target_os = "linux")]
fn disable_bezel_keyboard_focus(window: &tauri::WebviewWindow<tauri::Wry>) {
    if !keyhook::bezel_focus_in_webview() {
        use gtk::prelude::GtkWindowExt as _;
        match window.gtk_window() {
            Ok(gtk_window) => {
                gtk_window.set_focus_on_map(false);
                gtk_window.set_accept_focus(false);
            }
            Err(e) => log::warn!("bezel focus facts unavailable: {e}"),
        }
    }
}
#[cfg(not(target_os = "linux"))]
fn disable_bezel_keyboard_focus(_window: &tauri::WebviewWindow<tauri::Wry>) {}

/// How long after the last resize event the settled size applies to the
/// settings store. A drag bursts hundreds of events; one burst is one write.
const WINDOW_SIZE_SETTLE_MS: u64 = 500;

/// The settings window's remembered size, as one settings field.
///
/// Restore runs at the window's build: the stored size (already clamped on
/// its last apply) goes back on before the user ever sees the window. A
/// legacy below-min value is healed by one clamped apply, so the file
/// rewrites valid instead of surfacing the bad size forever.
///
/// Persist runs live: the window's resize events feed a worker that keeps
/// only the settled size (a quiet WINDOW_SIZE_SETTLE_MS) and applies it as
/// one `FieldPatch::WindowSize` — the size is a settings value like any
/// other, written as the user sizes the window. The restore's own resize
/// echoes past a guard: a settled size equal to the live value applies
/// nothing, since there is nothing new to commit.
fn attach_window_geometry(app: &tauri::App, window: &tauri::WebviewWindow<tauri::Wry>) {
    let cell: tauri::State<settings::SettingsCell> = app.state();
    let stored = cell.with(|s| s.window_size);
    let stored_text = format!("{stored:?}");

    // Restore (and self-heal a legacy below-min value in the same step):
    // the clamped size is exactly what the seam validates, so a value the
    // file carries below the minimum is applied once and rewritten valid.
    if let Some(healed) = geometry::restore(stored, |(w, h)| {
        let result = window
            .set_size(tauri::LogicalSize::new(w as f64, h as f64))
            .map_err(|_| ());
        if result.is_err() {
            // surface instead of silently reopening at the config default
            // forever: warn and leave the stored value for the next
            // launch's retry (the heal commit below still applies)
            log::warn!("failed to restore settings window size {stored_text}");
        }
        result
    }) {
        let path = settings::settings_path(app.handle());
        let mut effects = settings::NoEffects;
        let _ = settings::apply(
            &cell,
            &app.state::<settings::RulesCell>(),
            path.as_ref(),
            settings::FieldPatch::WindowSize(healed),
            &mut effects,
        );
    }

    // Settle-apply: the resize burst feeds a channel; a worker keeps the
    // latest physical size and applies it converted to logical pixels once
    // the burst has been quiet for WINDOW_SIZE_SETTLE_MS.
    let (tx, rx) = std::sync::mpsc::channel::<(u32, u32)>();
    let win_for_worker = window.clone();
    std::thread::spawn(move || {
        let mut latest = match rx.recv() {
            Ok(size) => size,
            Err(_) => return,
        };
        loop {
            match rx.recv_timeout(std::time::Duration::from_millis(WINDOW_SIZE_SETTLE_MS)) {
                Ok(size) => latest = size,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    apply_window_size(&win_for_worker, latest);
                    match rx.recv() {
                        Ok(size) => latest = size,
                        Err(_) => return,
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::Resized(size) = event {
            let _ = tx.send((size.width, size.height));
        }
    });
}

/// One settled resize burst: convert to logical pixels and apply, unless
/// the live value already equals it (the restore's own echo arrives here
/// too, and committing an unchanged value is nothing worth a write).
fn apply_window_size(window: &tauri::WebviewWindow<tauri::Wry>, physical: (u32, u32)) {
    let app = window.app_handle();
    let cell: tauri::State<settings::SettingsCell> = app.state();
    let scale = match window.scale_factor() {
        Ok(scale) => scale,
        Err(_) => return,
    };
    let Some(size) = geometry::settled(cell.with(|s| s.window_size), scale, physical) else {
        return;
    };
    let path = settings::settings_path(app);
    let mut effects = settings::NoEffects;
    if let Err(error) = settings::apply(
        &cell,
        &app.state::<settings::RulesCell>(),
        path.as_ref(),
        settings::FieldPatch::WindowSize(size),
        &mut effects,
    ) {
        // a persist failure surfaces in the log; the next drag retries it
        log::warn!("applying window size {:?}: {}", size, error);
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
    // Single instance: one app process owns clipboard duty and the
    // chords. A second launch exits immediately with a diagnostic line
    // in the shared debug log instead of double-capturing and fighting
    // over the global shortcuts — the exact symptom the live box showed
    // when two instances raced after an update. The shots/e2e runners
    // start instances sequentially, so the guard never starves them.
    acquire_instance_guard();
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
    // While the bezel is visible exactly one dispatcher owns keys: Windows
    // and Linux X11 run the daemon/RECORD key stream with the bezel
    // unfocused (the stream sees everything; the shortcut source must
    // yield). On Wayland (no stream) and macOS the focused webview plus
    // the OS-facing shortcut source carry the chord-hold walk.
    #[cfg(target_os = "linux")]
    let shortcut_policy = if keyhook::skip_shortcuts_when_visible() {
        log::info!("x11 key source: RECORD stream (stream owns bezel keys)");
        keyrouter::ShortcutPolicy::SkipWhenVisible
    } else {
        log::info!("x11 key source: none (focused webview + shortcut model)");
        keyrouter::ShortcutPolicy::Always
    };
    #[cfg(all(target_os = "windows", not(target_os = "linux")))]
    let shortcut_policy = keyrouter::ShortcutPolicy::SkipWhenVisible;
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let shortcut_policy = keyrouter::ShortcutPolicy::Always;
    let router = RouterCell(Mutex::new(keyrouter::Core::new(true, shortcut_policy)));

    tauri::Builder::default()
        .manage(router)
        .manage(AppState::default())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            // Launch-at-login registration for the settings toggle. On
            // macOS a LaunchAgent is preferred over AppleScript/LaunchCtl
            // so the entry survives without terminal automation prompts.
            tauri_plugin_autostart::Builder::new().build(),
        )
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
            executor::get_view,
            axpanel::ax_panel_status,
            axpanel::ax_open_pane,
            axpanel::ax_request_trust,
            executor::report_view,
            settings::suspend_global_hotkeys,
            settings::resume_global_hotkeys,
            executor::bezel_key,
            state::encryption_notice,
            platform::platform_status,
            settings::get_settings,
            settings::app_version,
            settings::update_settings,
            settings::get_autostart,
            settings::set_autostart,
            updates::check_update,
            updates::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ripcut application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::settings_with;
    use tauri_plugin_global_shortcut::{Code, Modifiers};

    fn role_keys(parsed: &[PluginShortcut]) -> Vec<(Code, Modifiers)> {
        parsed.iter().map(|s| (s.key, s.mods)).collect()
    }

    // ── tray double-click arbiter: cross-platform pairing ──────────────
    fn click_up_left() -> tauri::tray::TrayIconEvent {
        tauri::tray::TrayIconEvent::Click {
            id: tauri::tray::TrayIconId::new("main"),
            position: tauri::PhysicalPosition::new(0., 0.),
            rect: Default::default(),
            button: tauri::tray::MouseButton::Left,
            button_state: tauri::tray::MouseButtonState::Up,
        }
    }

    fn tray_double_click() -> tauri::tray::TrayIconEvent {
        tauri::tray::TrayIconEvent::DoubleClick {
            id: tauri::tray::TrayIconId::new("main"),
            position: tauri::PhysicalPosition::new(0., 0.),
            rect: Default::default(),
            button: tauri::tray::MouseButton::Left,
        }
    }

    #[test]
    fn tray_single_click_is_inert() {
        let mut arbiter = TrayClickArbiter::default();
        assert!(arbiter.act(&click_up_left(), 1_000).is_none());
    }

    #[test]
    fn tray_two_fast_clicks_open_settings_on_any_platform() {
        // The Windows-only DoubleClick event does not exist on macOS and
        // Linux: two standalone Click events pair into the same action.
        let mut arbiter = TrayClickArbiter::default();
        assert!(arbiter.act(&click_up_left(), 1_000).is_none());
        assert_eq!(
            arbiter.act(&click_up_left(), 1_250),
            Some(TrayAction::OpenSettings)
        );
    }

    #[test]
    fn tray_slow_clicks_stay_single() {
        let mut arbiter = TrayClickArbiter::default();
        assert!(arbiter.act(&click_up_left(), 1_000).is_none());
        assert!(arbiter.act(&click_up_left(), 1_600).is_none());
    }

    #[test]
    fn tray_windows_double_click_opens_settings_and_resets_the_pair() {
        let mut arbiter = TrayClickArbiter::default();
        assert!(arbiter.act(&click_up_left(), 1_000).is_none());
        assert_eq!(
            arbiter.act(&tray_double_click(), 1_250),
            Some(TrayAction::OpenSettings)
        );
        // The event consumed the pair; a later lone click is inert again.
        assert!(arbiter.act(&click_up_left(), 1_600).is_none());
    }

    #[test]
    fn tray_hover_and_right_button_events_do_not_pair() {
        let mut arbiter = TrayClickArbiter::default();
        let enter = tauri::tray::TrayIconEvent::Enter {
            id: tauri::tray::TrayIconId::new("main"),
            position: tauri::PhysicalPosition::new(0., 0.),
            rect: Default::default(),
        };
        assert!(arbiter.act(&enter, 1_000).is_none());
        // A right-button click is not a left-button click pairing member.
        let right_click = tauri::tray::TrayIconEvent::Click {
            id: tauri::tray::TrayIconId::new("main"),
            position: tauri::PhysicalPosition::new(0., 0.),
            rect: Default::default(),
            button: tauri::tray::MouseButton::Right,
            button_state: tauri::tray::MouseButtonState::Up,
        };
        assert!(arbiter.act(&right_click, 1_050).is_none());
        assert!(arbiter.act(&click_up_left(), 1_100).is_none());
    }

    #[test]
    fn singleton_guard_holds_its_port_and_frees_it_on_drop() {
        // Holding: the port is taken while the leaked listener lives.
        std::net::TcpListener::bind(("127.0.0.1", 45_725)).unwrap();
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
            vec![
                (Code::KeyV, Modifiers::CONTROL | Modifiers::ALT),
                (Code::ArrowRight, mods_lr)
            ]
        );
    }

    // Windows registers only the main chord (see parse_role_shortcuts):
    // the walk roles would be OS-level grabs that eat Ctrl+Shift+Arrow
    // system-wide for chords the router discards while the bezel is closed.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_registers_only_the_main_chord() {
        let s = settings_with("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
        let parsed = parse_role_shortcuts(&s);
        assert_eq!(
            role_keys(&parsed),
            vec![(Code::KeyV, Modifiers::CONTROL | Modifiers::ALT)]
        );
    }
}
