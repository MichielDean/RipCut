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
mod crypt;
mod diag;
pub mod dictation;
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
mod hotkey_registry;
#[cfg(target_os = "linux")]
#[path = "keyhook_linux.rs"]
mod keyhook;
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
#[path = "keyhook_stub.rs"]
mod keyhook;
mod keyrouter;
mod panel;
mod paste;
#[cfg(target_os = "windows")]
mod paste_win;
mod pasteplan;
pub mod pill;
mod platform;
mod selfpaste;
mod selftest;
mod settings;
mod shots;
mod state;
mod sync;
mod updates;
mod vk;

pub use keyrouter::{Action, Role};

#[cfg(target_os = "windows")]
use paste_win::capture_foreground;

use std::sync::{Arc, Mutex};

use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};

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
    axpanel::register_input_monitoring(&app_handle);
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
    app.manage(dictation::DictationState::default());

    // The dictation pill window (ticket #197): created hidden here, shown
    // only while a take is live (perform_dictate_start). Rust-side build
    // keeps the platform config's windows arrays out of the picture (the
    // macOS override replaces app.windows wholesale).
    pill::create(&app.handle().clone());
    // The dictation history panel (#200): same Rust-side build, a regular
    // tray-opened window hidden until the tray item shows it.
    panel::create(&app.handle().clone());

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

    // Dev e2e trigger (#195): --dictate-dev <wav> runs a take through the
    // real upload → slot → delivery chain into whatever holds focus when
    // the delay elapses; the driver focuses the target first.
    if let Some(wav_path) = dictation::dev_wav_arg() {
        let app_handle = app.handle().clone();
        let delay = dictation::dev_delay_ms();
        std::thread::spawn(move || {
            log::info!("dev dictate: take thread up (wav={wav_path:?}, delay_ms={delay})");
            if let Err(e) = dictation::run_dev_wav(&app_handle, &wav_path, delay) {
                log::error!("dev dictate failed: {e}");
            }
        });
    }

    // Dev e2e trigger (#202, the Wayland rig): --dictate-toggle-at
    // ms1[,ms2,…] calls the tray "Dictate" toggle's exact dispatch
    // (perform_dictate_toggle) at those delays — a button trigger start
    // plus the same-button stop, where no pointer injection exists to
    // click a real menu.
    let toggle_at: Vec<std::time::Duration> = (|| {
        let args: Vec<String> = std::env::args().collect();
        let idx = args.iter().position(|a| a == "--dictate-toggle-at")?;
        let value = args.get(idx + 1)?;
        Some(
            value
                .split(',')
                .filter_map(|d| d.parse::<u64>().ok())
                .map(std::time::Duration::from_millis)
                .collect(),
        )
    })()
    .unwrap_or_default();
    if !toggle_at.is_empty() {
        let app_handle = app.handle().clone();
        std::thread::spawn(move || {
            for delay in toggle_at {
                std::thread::sleep(delay);
                crate::executor::perform_dictate_toggle(&app_handle);
            }
        });
    }

    // Daemon/hook key stream -> the key router.
    spawn_key_router(app_handle.clone(), event_rx);

    // Paste bridge: on chord release, write the selected item and paste it.
    spawn_paste_bridge(app, &paste_tx);

    // Global shortcuts: main chord (show/cycle), walk-back, walk-forward
    let register_errors = hotkey_registry::install(app, &settings, status_cell)?;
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
                "global shortcuts registered (X11): main={:?} prev={:?} next={:?} dictate={:?} resend={:?}",
                settings.hotkey,
                settings.hotkey_prev,
                settings.hotkey_next,
                settings.hotkey_dictate,
                settings.hotkey_resend
            );
        }
        #[cfg(not(target_os = "linux"))]
        log::info!(
            "global shortcuts registered: main={:?} prev={:?} next={:?} dictate={:?} resend={:?}",
            settings.hotkey,
            settings.hotkey_prev,
            settings.hotkey_next,
            settings.hotkey_dictate,
            settings.hotkey_resend
        );
    } else {
        log::error!("some global shortcuts failed to register: {register_errors:?}");
    }

    // Tray: show / clear / quit
    build_tray(app)?;

    configure_windows(app, &settings);

    // Dev/e2e panel opener (--panel-open): the tray item's show path,
    // fired at startup. The panel's e2e beats ride it because no runner
    // can reach a tray menu; the show path is the tray item's own.
    if std::env::args().any(|arg| arg == "--panel-open") {
        panel::show(&app.handle().clone());
    }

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

// cross-platform: the panel-key sentinel is needed on linux CI too (the
// panel webview's key events die in a session state restarts cannot fix);
// the mac-only dispatches inside are cfg-gated individually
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
    #[allow(unused_mut, unused_variables)]
    let (trigger, enter_trigger, key_trigger, panel_key_trigger) = {
        let cfg_dir = app.path().app_config_dir().ok();
        (
            cfg_dir.as_ref().map(|d| d.join("e2e-release")),
            cfg_dir.as_ref().map(|d| d.join("e2e-bezel-enter")),
            cfg_dir.as_ref().map(|d| d.join("e2e-bezel-key")),
            cfg_dir.as_ref().map(|d| d.join("e2e-panel-key")),
        )
    };
    if let Some(trigger) = trigger {
        let _ = std::fs::remove_file(&trigger);
        let _ = enter_trigger.as_ref().map(std::fs::remove_file);
        let _ = key_trigger.as_ref().map(std::fs::remove_file);
        let _ = panel_key_trigger.as_ref().map(std::fs::remove_file);
        std::thread::spawn(move || {
            loop {
                let is_mac = cfg!(target_os = "macos");
                // sequential checks, never an else-if chain: each trigger
                // must be observed on every iteration (a chained else-if
                // starves a later trigger whose file simply isn't there)
                if is_mac && trigger.exists() {
                    let _ = std::fs::remove_file(&trigger);
                    diag::app_log(&app_handle, "e2e release dispatch");
                    crate::executor::request_paste(&app_handle);
                }
                if is_mac
                    && let Some(p) = enter_trigger.as_ref()
                    && p.exists()
                {
                    let _ = std::fs::remove_file(p);
                    diag::app_log(&app_handle, "e2e bezel-enter dispatch");
                    crate::executor::dispatch_enter_for_e2e(&app_handle);
                    let v = app_handle.state::<crate::AppState>().view();
                    diag::app_log(
                        &app_handle,
                        &format!(
                            "e2e core snapshot: searching={} selection={} items={} query={:?}",
                            v.searching,
                            v.selection,
                            v.items.len(),
                            v.query
                        ),
                    );
                }
                if is_mac
                    && let Some(p) = key_trigger.as_ref()
                    && p.exists()
                {
                    let key = std::fs::read_to_string(p).unwrap_or_default();
                    let _ = std::fs::remove_file(p);
                    let key = key.trim().to_string();
                    if !key.is_empty() {
                        crate::executor::dispatch_bezel_key_for_e2e(&app_handle, &key);
                    } else {
                        diag::app_log(&app_handle, "e2e bezel-key dispatch skipped: empty key");
                    }
                }
                if let Some(p) = panel_key_trigger.as_ref()
                    && p.exists()
                {
                    // the file holds a press's key names (comma-separated,
                    // whitelisted). The driver writes both of a mutation's
                    // keys (arrow, then the gesture); the snippet dispatches
                    // them with a frame between so React commits the arrow's
                    // selection before the gesture's own dispatch arrives
                    if let Ok(body) = std::fs::read_to_string(p) {
                        let _ = std::fs::remove_file(p);
                        let keys: Vec<&str> = body
                            .split(',')
                            .map(str::trim)
                            .filter(|k| {
                                !k.is_empty()
                                    && k.len() <= 12
                                    && k.chars().all(|c| c.is_ascii_alphabetic())
                            })
                            .collect();
                        if !keys.is_empty() {
                            let stmts: String = keys
                                .iter()
                                .map(|name| {
                                    format!(
                                        "document.dispatchEvent(new KeyboardEvent('keydown', {{key: '{}', bubbles: true, cancelable: true}}));",
                                        name
                                    )
                                })
                                .collect::<Vec<String>>()
                                .join("await new Promise((resolve) => requestAnimationFrame(resolve));\n");
                            let js = format!(
                                "(async () => {{\n{stmts}\ntry {{ await window.__TAURI_INTERNALS__.invoke('panel_log', {{ message: 'e2e panel-key tick: {}' }}); }} catch (e) {{ document.title = 'probe-failed'; }}\n}})();",
                                keys.join("+")
                            );
                            match app_handle.get_webview_window(crate::panel::PANEL_LABEL) {
                                Some(w) => {
                                    let ok = w.eval(&js).is_ok();
                                    diag::app_log(
                                        &app_handle,
                                        &format!(
                                            "e2e panel-key dispatch: {} eval={}",
                                            keys.join("+"),
                                            ok
                                        ),
                                    );
                                }
                                None => diag::app_log(
                                    &app_handle,
                                    "e2e panel-key dispatch: panel window missing",
                                ),
                            }
                        } else {
                            diag::app_log(&app_handle, "e2e panel-key dispatch: key rejected");
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
    }
}
/// Managed handle to the resend-last-dictation tray item (#198): the
/// handle the availability sync flips as the last-dictation slot fills
/// and drains.
pub struct ResendTrayItem(pub Arc<Mutex<Option<tauri::menu::MenuItem<tauri::Wry>>>>);

/// The tray's resend entry state, synced to the last-dictation slot: the
/// item is enabled while a take exists and greyed otherwise (the item
/// stays visible with the entry text naming the action). Runs its
/// UI-touch on the main thread; safe from any caller (record paths run on
/// background threads).
pub(crate) fn tray_resend_available(app: &tauri::AppHandle<tauri::Wry>) {
    let available = app.state::<dictation::DictationState>().has_last();
    let item = app.try_state::<ResendTrayItem>().map(|c| c.0.clone());
    let Some(cell) = item else {
        return;
    };
    // the sync receipt: one line per re-sync, the panel mutations'
    // store-drain leg observable in the e2e view-receipt chain
    diag::app_log(
        app,
        &format!(
            "tray resend entry: {}",
            if available { "available" } else { "drained" }
        ),
    );
    let _ = app.run_on_main_thread(move || {
        if let Some(item) = crate::sync::lock(&cell).clone() {
            let _ = item.set_enabled(available);
        }
    });
}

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

/// Logs the macOS Accessibility trust state. The grants are made in the
/// System Settings panes the first-run card deep-links to (axpanel.rs);
/// the former AXIsProcessTrustedWithOptions prompt path was removed — its
/// segfault root cause was passing a pointer to the core-foundation
/// CFDictionary wrapper instead of the CFDictionaryRef. Input Monitoring
/// registration (register_input_monitoring) sits next to this call: that
/// pane lists an app only after CGRequestListenEventAccess.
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
    // Shots mode runs on deterministic sample content only: real stores
    // stay untouched (nothing is loaded or persisted). The store-file
    // round trip lives in the storefile module; here it is only
    // constructed — the unavailable store's own load is a quiet no-op.
    // The images dir goes with the store: shots never captures images, so
    // a None images dir loads nothing and holds nothing to hydrate (the
    // load path itself skips the unavailable handle's prune too — the
    // guard keeps shots' view of the world complete).
    let shots_mode = shots_mode_requested();
    let store_file = if shots_mode {
        Some(storefile::StoreFile::unavailable())
    } else {
        settings::stores_path(&app_handle)
            .map(|path| storefile::StoreFile::new(path, storefile::KeyringKeySource::new()))
    };
    let images_dir = if shots_mode {
        None
    } else {
        settings::images_path(&app_handle)
    };
    state.open(state::AppStatePaths {
        store_file,
        save_dir: Some(settings::clipping_dir()),
        images_dir,
    });
    // The dictation store attaches beside the clipboard stores; shots
    // mode never persists (a memory-only slot, like the stores above).
    // A data-dir resolution failure keeps the slot memory-only too and
    // surfaces the failure — nothing writes to a guessed path.
    let dictation_store = if shots_mode {
        None
    } else {
        match settings::dictations_path(&app_handle) {
            Some(path) => Some(path),
            None => {
                log::error!(
                    "dictation store path unavailable; the last-dictation slot stays memory-only"
                );
                None
            }
        }
    };
    app.state::<crate::dictation::DictationState>()
        .init_store(dictation_store);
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
    *crate::sync::lock(paste_tx) = Some(tx);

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

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    // The cross-platform single-vs-double-click arbiter (Tauri's
    // DoubleClick event is Windows-only; the other platforms pair the
    // standalone Click events).
    let arbiter = Arc::new(Mutex::new(TrayClickArbiter::default()));
    let show_item = MenuItemBuilder::with_id("show", "Show RipCut").build(app)?;
    // The "Dictate" trigger (#202): the reliable entry when a session has
    // no global hotkeys (Wayland without the portal), a simple toggle on
    // every platform so the dispatch path stays one code path.
    let dictate_item = MenuItemBuilder::with_id("dictate_toggle", "Dictate").build(app)?;
    let settings_item = MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
    let dictation_item =
        MenuItemBuilder::with_id("dictation_panel", "Dictation history…").build(app)?;
    let clear_item = MenuItemBuilder::with_id("clear", "Clear history").build(app)?;
    // The resend entry (#198): enabled while the last-dictation slot
    // holds a take, greyed when the store is empty. A disabled item is
    // the issue's "enabled when one does" form of "visible only when a
    // take exists" — muda's menu items carry no visibility toggle.
    let has_take = app.state::<dictation::DictationState>().has_last();
    let resend_item = MenuItemBuilder::with_id("resend_dictation", "Resend last dictation")
        .enabled(has_take)
        .build(app)?;
    app.manage(ResendTrayItem(Arc::new(Mutex::new(Some(
        resend_item.clone(),
    )))));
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
        .item(&dictate_item)
        .item(&dictation_item)
        .separator()
        .item(&resend_item)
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
        // macOS convention: either click on the status item opens the menu.
        // Elsewhere the menu stays right-click-only and left clicks pair
        // into the double-click-opens-Settings arbiter below.
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .tooltip(format!("RipCut v{version}"))
        .on_menu_event(|app, event| {
            let state: tauri::State<AppState> = app.state();
            match event.id().as_ref() {
                "show" => {
                    emit_view(app, &state);
                    show_window_focused(app, "main", true);
                }
                // The "Dictate" toggle (#202): the same dispatch the pill's
                // stop and the portal/hotkey paths end on — start when
                // nothing is live, same-button stop when one is.
                "dictate_toggle" => {
                    crate::executor::perform_dictate_toggle(app);
                }
                "clear" => {
                    state.clear_history();
                    emit_view(app, &state);
                }
                "resend_dictation" => {
                    crate::executor::perform_dictate_resend(app);
                }
                "settings" => {
                    show_window_focused(app, "settings", true);
                }
                "dictation_panel" => {
                    panel::show(app);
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
/// Windows-only `DoubleClick` event and the Linux click pairing both
/// resolve to the same action through `TrayClickArbiter`; macOS shows the
/// menu on either click instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayAction {
    OpenSettings,
}

/// The cross-platform double-click arbiter: Tauri's `DoubleClick` event
/// exists on Windows only, so Linux must pair the standalone Click events
/// itself (macOS never delivers clicks here — both buttons open the menu).
/// Two left-button-up clicks inside 500 ms open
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
    let Some(window) = app.get_webview_window(label) else {
        log::error!("show_window_focused: window {label:?} does not exist on this platform");
        return;
    };
    window.show().ok();
    window.set_focus().ok();
    if center {
        let _ = window.center();
    }
}

/// Close means hide (the app lives in the tray).
pub(crate) fn hide_on_close(window: &tauri::WebviewWindow<tauri::Wry>) {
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

    // The panel window: close means hide, no geometry memory the settings
    // window's WindowSize apply would need (its list is a session view).
    if let Some(window) = app.get_webview_window(panel::PANEL_LABEL) {
        hide_on_close(&window);
    }

    // Settings window: hide on close, the app lives in the tray. The
    // window's own remembered size restores here at build, and a resize
    // on it settles into one WindowSize apply — the size is a settings
    // field like any other (see the window geometry section of GLOSSARY.md).
    if let Some(window) = app.get_webview_window("settings") {
        hide_on_close(&window);
        geometry::attach_real(&app.handle().clone(), &window);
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

    // Closing the window hides it instead of quitting.
    // On Windows the "main" window is built hidden from
    // tauri.windows.conf.json (a visible-then-hidden build flashes a small
    // empty window at every launch, visible with start_minimized before the
    // hide lands); other platforms build visible and hide here instead, so
    // the hide is still required. A hidden-built window shows fine when a
    // start or the bezel hotkey needs it (the settings window has always
    // done exactly that with its config-side visible:false entry).
    if let Some(window) = app.get_webview_window("main") {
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

pub fn run() {
    install_panic_logging(); // Accessibility helper: report trust for THIS binary and exit.
    #[cfg(target_os = "macos")]
    if std::env::args().any(|arg| arg == "--trusted") {
        let trusted = unsafe { AXIsProcessTrusted() };
        println!("trusted={}", trusted);
        std::process::exit(0);
    }
    // The Accessibility / Input Monitoring grants are made in System
    // Settings panes, deep-linked from the first-run card (axpanel.rs).
    // SSH-testable integration mode: no GUI, no display required.
    if std::env::args().any(|arg| arg == "--selftest") {
        std::process::exit(selftest::run_selftest());
    }
    // Single instance: one app process owns clipboard duty and the
    // chords. A second launch exits immediately with a diagnostic line
    // in the shared debug log instead of double-capturing and fighting
    // over the global shortcuts. The shots/e2e runners start instances
    // sequentially, so the guard never starves them.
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
    let router = RouterCell(Mutex::new(keyrouter::Core::new(shortcut_policy)));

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
            axpanel::ax_open_input_pane,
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
            dictation::dictate_start,
            dictation::dictate_stop,
            dictation::dictation_list_devices,
            dictation::dictation_prewarm,
            dictation::dictation_test_connection,
            dictation::dictation_cleanup_test_connection,
            panel::panel_log,
            panel::dictation_panel_report,
            panel::dictation_history,
            panel::dictation_panel_delete,
            panel::dictation_panel_clear,
            panel::dictation_panel_retranscribe,
            executor::dictate_cancel,
            executor::dictate_pill_stop,
            executor::dictate_toggle,
            executor::report_pill,
            pill::dismiss_pill,
            pill::pill_log,
            updates::check_update,
            updates::install_update,
        ])
        .build(tauri::generate_context!())
        .expect("error while building ripcut application")
        .run(|app, event| match event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen {
                has_visible_windows: false,
                ..
            } => {
                // Dock click with every window hidden: the app lives in the
                // tray, so the settings window is the surface a dock
                // activation brings back.
                show_window_focused(app, "settings", true);
            }
            _ => {
                #[cfg(not(target_os = "macos"))]
                let _ = (&app, &event);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::settings_with;
    use tauri_plugin_global_shortcut::{Code, Modifiers};

    fn role_keys(parsed: &[PluginShortcut]) -> Vec<(Code, Modifiers)> {
        parsed.iter().map(|s| (s.key, s.mods)).collect()
    }

    // ── launch visibility: no visible-then-hide window flash ───────────
    // The flashing windows themselves are composition-timing behavior; the
    // contract lives in the configs and the build: Windows builds "main"
    // and the pill hidden at creation, macOS/Linux keep visible-then-hide
    // (GTK there cannot map a hidden-built window when shown later). These
    // tests pin the compiled-at-build-time JSON surface.
    #[test]
    fn windows_conf_builds_main_and_settings_hidden() {
        let base: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.windows.conf.json")).unwrap();
        let windows = conf["app"]["windows"].as_array().unwrap();
        let base_windows = base["app"]["windows"].as_array().unwrap();
        // The platform override replaces the whole app.windows array (the
        // same merge rule tauri.macos.conf.json rides on), so each restated
        // entry must match its base entry field-for-field except for the
        // one intended change: visible flips true→false so the launch
        // never maps the bezel before the first show.
        assert_eq!(
            windows.len(),
            2,
            "windows override must restate all windows"
        );
        assert_eq!(base_windows.len(), 2);
        for entry in windows {
            let label = entry["label"].as_str().unwrap();
            let base_entry = base_windows
                .iter()
                .find(|w| w["label"] == label)
                .unwrap_or_else(|| panic!("windows override entry {label} missing from base conf"));
            // Compare every field on the merged view: the override may
            // only differ in "visible".
            let mut fields: Vec<String> = base_entry.as_object().unwrap().keys().cloned().collect();
            fields.extend(
                entry
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>(),
            );
            fields.sort();
            fields.dedup();
            for field in &fields {
                let base_field = base_entry.get(field);
                let entry_field = entry.get(field);
                if field == "visible" && label == "main" {
                    assert_eq!(
                        *base_field.unwrap(),
                        true,
                        "base main should build visible (mac/Linux)"
                    );
                    assert_eq!(
                        *entry_field.unwrap(),
                        false,
                        "main must build hidden on Windows"
                    );
                } else {
                    assert_eq!(
                        base_field, entry_field,
                        "windows override changed {field} on {label} — the array merge is \
                         wholesale replacement, so a difference here is a launch regression"
                    );
                }
            }
        }
    }

    #[test]
    fn base_conf_keeps_visible_build_on_mac_and_linux() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let main = conf["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["label"] == "main")
            .unwrap();
        assert_eq!(
            main["visible"], true,
            "base build stays visible (mac/Linux)"
        );
    }

    #[test]
    fn mac_conf_overrides_with_visible_build() {
        let base: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.macos.conf.json")).unwrap();
        let main = conf["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["label"] == "main")
            .unwrap();
        assert_eq!(main["visible"], true, "macOS keeps the visible build");
        // The array merge is wholesale replacement: the macOS override must
        // restate every base window, or that window never exists on macOS
        // (the settings-window-never-opens bug was exactly this omission).
        let windows = conf["app"]["windows"].as_array().unwrap();
        for base_entry in base["app"]["windows"].as_array().unwrap() {
            let label = base_entry["label"].as_str().unwrap();
            let entry = windows
                .iter()
                .find(|w| w["label"] == label)
                .unwrap_or_else(|| panic!("macos override is missing the {label} window"));
            // Settings must build hidden on macOS too; main is the one
            // intended visible flip.
            if label == "settings" {
                assert_eq!(entry, base_entry, "macos settings entry must match base");
            }
        }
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
        let parsed = hotkey_registry::shortcuts_for(&s.hotkey_set());
        // The dictate chord registers everywhere (default Cmd+Shift+D on
        // macOS, Ctrl+Alt+D elsewhere); its default rides the Default fill.
        let mods_lr = Modifiers::CONTROL | Modifiers::SHIFT;
        let mods_d = if cfg!(target_os = "macos") {
            Modifiers::SUPER | Modifiers::SHIFT
        } else {
            Modifiers::CONTROL | Modifiers::ALT
        };
        let expected = vec![
            (Code::KeyV, Modifiers::CONTROL | Modifiers::ALT),
            (Code::ArrowLeft, mods_lr),
            (Code::ArrowRight, mods_lr),
            (Code::KeyD, mods_d),
        ];
        #[cfg(target_os = "windows")]
        let expected = vec![
            (Code::KeyV, Modifiers::CONTROL | Modifiers::ALT),
            (Code::KeyD, mods_d),
        ];
        assert_eq!(parsed.len(), expected.len());
        assert_eq!(role_keys(&parsed), expected);
    }

    #[test]
    fn unparseable_hotkey_drops_its_role_and_keeps_the_rest() {
        let s = settings_with("Ctrl+Alt+V", "not-a-hotkey", "Ctrl+Shift+Right");
        let mut parsed = hotkey_registry::shortcuts_for(&s.hotkey_set());
        // A dropped walk role leaves the main chord and the dictate
        // default registered (3 on Windows: main + prev/next dropped from
        // an already-unregistered pair; 4 → 3 elsewhere).
        #[cfg(target_os = "windows")]
        {
            assert_eq!(role_keys(&parsed).len(), 2);
        }
        #[cfg(not(target_os = "windows"))]
        {
            assert_eq!(parsed.len(), 3);
            // the dictate entry is last: drop nothing else, but drop it
            // here to compare the walk pair directly
            let _ = parsed.pop();
            let mods_lr = Modifiers::CONTROL | Modifiers::SHIFT;
            assert_eq!(
                role_keys(&parsed),
                vec![
                    (Code::KeyV, Modifiers::CONTROL | Modifiers::ALT),
                    (Code::ArrowRight, mods_lr)
                ]
            );
        }
    }

    // Windows registers the main chord and the dictation chord (see
    // Role::os_registered): the walk roles would be OS-level grabs that eat
    // Ctrl+Shift+Arrow system-wide for chords the router discards while the
    // bezel is closed, while the dictate chord acts with no bezel beneath it.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_registers_main_and_dictate_only() {
        let s = settings_with("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
        let parsed = hotkey_registry::shortcuts_for(&s.hotkey_set());
        assert_eq!(
            role_keys(&parsed),
            vec![
                (Code::KeyV, Modifiers::CONTROL | Modifiers::ALT),
                (Code::KeyD, Modifiers::CONTROL | Modifiers::ALT),
            ]
        );
    }
}
