//! Bezel lifecycle (Rust owns history and the selection index):
//!   hold Ctrl/Cmd+Shift, tap V → bezel appears at the newest item
//!   tap the chord again        → step backward one position
//!   release the modifiers      → selection is written to the clipboard and pasted
//!   Esc                        → cancel (frontend)

mod state;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rdev::{listen, Event, EventType, Key};
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut};

use state::{AppState, HistoryItem};

const HISTORY_EVENT: &str = "history-updated";
const SHOW_EVENT: &str = "bezel-show";
const CYCLE_EVENT: &str = "bezel-cycle";
const PASTE_EVENT: &str = "paste-selected";

fn main_chord_modifier() -> Key {
    // The chord's release key. macOS uses Cmd by default; elsewhere Ctrl.
    if cfg!(target_os = "macos") {
        Key::MetaLeft
    } else {
        Key::ControlLeft
    }
}

fn matches_chord_modifier(key: &Key) -> bool {
    let chord = main_chord_modifier();
    (*key == chord)
        || (*key == Key::MetaRight && chord == Key::MetaLeft)
        || (*key == Key::ControlRight && chord == Key::ControlLeft)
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
    let _ = enigo.key(modifier, Direction::Press);
    let _ = enigo.key(Key::Unicode('v'), Direction::Click);
    let _ = enigo.key(modifier, Direction::Release);
    Ok(())
}

fn write_selected_item(app: &tauri::AppHandle<tauri::Wry>, item: &HistoryItem) {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    app.clipboard()
        .write_text(item.content.clone())
        .map_err(|e| eprintln!("failed to write clipboard: {e}"))
        .ok();
}

pub fn run() {
    let overlay_visible = Arc::new(AtomicBool::new(false));
    let chord_held = Arc::new(AtomicBool::new(false));
    let paste_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>> =
        Arc::new(Mutex::new(None));

    // rdev listener: detect the chord modifier's release. Plugin shortcuts
    // cannot see "which modifier was released".
    {
        let overlay_visible = overlay_visible.clone();
        let chord_held = chord_held.clone();
        let paste_tx = paste_tx.clone();

        std::thread::spawn(move || {
            let callback = move |event: Event| match event.event_type {
                EventType::KeyRelease(key) if matches_chord_modifier(&key) => {
                    chord_held.store(false, Ordering::SeqCst);
                    if overlay_visible.load(Ordering::SeqCst) {
                        overlay_visible.store(false, Ordering::SeqCst);
                        // Selection is resolved on the paste thread, since it
                        // needs the app state.
                        if let Some(tx) = paste_tx.lock().unwrap().as_ref() {
                            let _ = tx.send(());
                        }
                    }
                }
                EventType::KeyPress(key) if matches_chord_modifier(&key) => {
                    chord_held.store(true, Ordering::SeqCst);
                }
                _ => {}
            };
            if let Err(error) = listen(callback) {
                eprintln!("failed to listen to keyboard events: {:?}", error);
            }
        });
    }

    tauri::Builder::default()
        .manage(AppState::default())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, _shortcut, event| {
                    if event.state() != tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        return;
                    }
                    if let Some(window) = app.get_webview_window("main") {
                        let state: tauri::State<AppState> = app.state();
                        if window.is_visible().unwrap_or(false) {
                            state.step_back();
                            let _ = window.emit(CYCLE_EVENT, ());
                            let _ = window.emit(HISTORY_EVENT, state.items_view());
                        } else {
                            let _ = window.emit(SHOW_EVENT, ());
                            let _ = window.emit(HISTORY_EVENT, state.items_view());
                            window.show().ok();
                            overlay_visible.store(true, Ordering::SeqCst);
                        }
                    }
                })
                .build(),
        )
        .setup(move |app| {
            let app_handle = app.handle().clone();

            // Background clipboard watcher: poll, dedupe, notify the UI
            {
                let app_handle = app_handle.clone();
                std::thread::spawn(move || {
                    state::watch_clipboard(app_handle, HISTORY_EVENT);
                });
            }

            // Paste bridge: on chord release, write the selected item to the
            // clipboard and simulate the OS paste.
            {
                let app_handle = app_handle.clone();
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                *paste_tx.lock().unwrap() = Some(tx);

                std::thread::spawn(move || {
                    while rx.recv().is_ok() {
                        let state: tauri::State<AppState> = app_handle.state();
                        let selected = state.selected_item();
                        if let Some(item) = selected {
                            write_selected_item(&app_handle, &item);
                            if let Err(error) = simulate_paste() {
                                eprintln!("paste failed: {error}");
                            }
                            if let Some(window) = app_handle.get_webview_window("main") {
                                let _ = window.hide();
                                let _ = window.emit(PASTE_EVENT, ());
                            }
                        } else if let Some(window) = app_handle.get_webview_window("main") {
                            let _ = window.hide();
                        }
                    }
                });
            }

            let shortcut = Shortcut::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::KeyV);
            app.global_shortcut().register(shortcut)?;

            let show_item = MenuItemBuilder::with_id("show", "Show RipCut").build(app)?;
            let clear_item = MenuItemBuilder::with_id("clear", "Clear history").build(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
            let menu = MenuBuilder::new(app)
                .item(&show_item)
                .separator()
                .item(&clear_item)
                .separator()
                .item(&quit_item)
                .build()?;

            let _tray = TrayIconBuilder::new()
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let state: tauri::State<AppState> = app.state();
                            let _ = window.emit(HISTORY_EVENT, state.items_view());
                            window.show().ok();
                            window.set_focus().ok();
                        }
                    }
                    "clear" => {
                        app.state::<AppState>().clear();
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.emit(HISTORY_EVENT, Vec::<HistoryItem>::new());
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            // Closing the window hides it instead of quitting
            if let Some(window) = app.get_webview_window("main") {
                let window_clone = window.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = window_clone.hide();
                    }
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            state::get_history,
            state::cancel_bezel,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ripcut application");
}
