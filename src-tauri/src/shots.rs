//! `ripcut --shots [outdir]`: launches the real app UI, walks every screen,
//! and captures each window as PNG. Serves three consumers:
//!   1. test suites — refreshed on every full run, so shots double as a
//!      visual record of what the UI actually looked like at that commit
//!   2. release sign-off reports — attach the run's shots so a human sees
//!      the real rendering before approving
//!   3. marketing — shots live committed in the repo under screenshots/
//! Output layout: <outdir>/<os>-<state>.png. Exits 0 when all shots saved,
//! 1 when any window could not be captured.

use std::path::PathBuf;
use std::time::Duration;

use tauri::Manager;

/// Called from Tauri setup when argv contains `--shots`. Drives the UI on a
/// worker thread and exits the app when the last shot lands.
pub fn run_shots(app: tauri::AppHandle<tauri::Wry>) {
    let outdir = std::env::args()
        .find(|a| a.starts_with("--shots="))
        .and_then(|a| a.split_once('=').map(|(_, v)| v.to_string()))
        .unwrap_or_else(|| "screenshots".to_string());
    std::thread::spawn(move || {
        let code = capture_all(&app, PathBuf::from(outdir));
        // Process-level exit: app.exit() would unwind into the clipboard
        // plugin's Drop path, where it panics on a None display.
        std::process::exit(code);
    });
}

fn show_main(app: &tauri::AppHandle<tauri::Wry>) -> bool {
    if let Some(window) = app.get_webview_window("main") {
        window
            .show()
            .ok()
            .and(window.center().ok())
            .and(window.set_focus().ok())
            .is_some()
    } else {
        false
    }
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn capture_all(app: &tauri::AppHandle<tauri::Wry>, outdir: PathBuf) -> i32 {
    let os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let dir = outdir.join(os);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::error!("shots: cannot create {dir:?}: {e}");
        return 1;
    }

    let state: tauri::State<crate::AppState> = app.state();

    // Deterministic sample content so shots show the product working, not an
    // empty bezel. The selected history item moves to favorites.
    state.push_history("deploy checklist: rustfmt, clippy, tarpaulin".into());
    state.push_history("https://github.com/MichielDean/RipCut/pull/42".into());
    state.push_history("ssh deploy@buildfarm -- ./release.sh v0.3.0".into());
    state.push_history("TODO: wire updater feed to staging channel".into());
    state.push_history("meeting notes: hotkey latency budget 30ms".into());
    for label in [
        "gpg --detach-sign dist/*.dmg".to_string(),
        "rustup run stable cargo deny check".to_string(),
        "export RIPCut_UPDATE_FEED=https://ripcut.dev/latest.json".to_string(),
    ] {
        state
            .push_history(label.clone())
            .then(|| state.favorite_selected());
    }

    // Each capture waits past the frontend's 1s view poll, so emitted
    // views are guaranteed to have been picked up before the shot.
    sleep(1200); // let the webview load and render the populated bezel

    let mut failures = Vec::new();

    // 1. Bezel — history view
    if !show_main(app) {
        failures.push("main window show");
    }
    crate::emit_view(app, &state);
    println!("shots: showing history view");
    sleep(1500);
    capture_window(app, "main", "RipCut", &dir.join("bezel-history.png"), &mut failures);

    // 2. Bezel — search
    let _ = state.toggle_search();
    for ch in "depl".chars() {
        let _ = state.push_search_char(ch);
    }
    crate::emit_view(app, &state);
    sleep(1500);
    capture_window(app, "main", "RipCut", &dir.join("bezel-search.png"), &mut failures);
    let _ = state.clear_search();

    // 3. Bezel — favorites
    let _ = state.toggle_store();
    crate::emit_view(app, &state);
    sleep(1500);
    capture_window(app, "main", "RipCut", &dir.join("bezel-favorites.png"), &mut failures);
    let _ = state.toggle_store(); // back to history

    // 4. Settings window (created hidden: center, show, and give the GTK
    // window time to realize before capture). On CI runners a web content
    // process crash can detach the window from the manager — recreate it.
    if let Some(window) = app.get_webview_window("settings") {
        let shown = window
            .center()
            .ok()
            .and(window.show().ok())
            .and(window.set_focus().ok())
            .is_some();
        if !shown {
            failures.push("settings window show");
        }
        sleep(1500);
        if window.outer_size().map(|s| s.width == 0).unwrap_or(true) {
            window.center().ok();
            window.hide().ok();
            sleep(200);
            window.show().ok();
            sleep(1500);
        }
    } else {
        // Recreate the detached window (web content crash on some CI
        // runners): same shape as the tauri.conf settings entry.
        let _ = tauri::WebviewWindowBuilder::new(app, "settings", tauri::WebviewUrl::default())
            .title("RipCut Settings")
            .inner_size(420.0, 360.0)
            .resizable(false)
            .build();
        sleep(2500);
    }
    capture_window(app, "settings", "RipCut Settings", &dir.join("settings.png"), &mut failures);

    if failures.is_empty() {
        println!("shots: all captured into {}", dir.display());
        0
    } else {
        for f in &failures {
            println!("shots: FAIL {f}");
        }
        1
    }
}

/// Capture a window as PNG, saving to `path`. Tries window-by-title capture
/// first (Windows, macOS: real session with a window manager). On the Linux
/// Xvfb test display no window manager publishes the EWMH client list, so a
/// monitor-capture cropped to the window's own bounds is the fallback.
fn capture_window(
    app: &tauri::AppHandle<tauri::Wry>,
    window_label: &str,
    title: &str,
    path: &std::path::Path,
    failures: &mut Vec<&'static str>,
) {
    let webview = app.get_webview_window(window_label);
    if webview.is_none() {
        failures.push("capture: app window gone");
        return;
    }
    for candidate in xcap::Window::all().unwrap_or_default() {
        if candidate.title().ok().as_deref() != Some(title) {
            continue;
        }
        match candidate.capture_image() {
            Ok(image) => match image.save(path) {
                Ok(()) => {
                    println!("shots: saved {}", path.display());
                    return;
                }
                Err(e) => {
                    log::error!("shots: save {path:?}: {e}");
                }
            },
            Err(e) => {
                log::error!("shots: capture '{title}': {e}");
            }
        }
    }
    // Fallback: crop a full-monitor capture to the window's physical bounds.
    if let Some(window) = webview {
        match (window.outer_position(), window.outer_size()) {
            (Ok(pos), Ok(size)) => {
                log::debug!(
                    "shots: fallback bounds for '{title}': pos=({},{}) size={}x{}",
                    pos.x, pos.y, size.width, size.height
                );
                match monitor_crop(pos.x, pos.y, size.width, size.height) {
                    Some(image) => match image.save(path) {
                        Ok(()) => {
                            println!("shots: saved {}", path.display());
                            return;
                        }
                        Err(e) => log::error!("shots: save {path:?}: {e}"),
                    },
                    None => log::error!("shots: monitor crop produced nothing for {title}"),
                }
            },
            (Err(e), _) | (_, Err(e)) => log::error!("shots: {title} bounds: {e}"),
        }
    } else {
        log::error!("shots: window '{window_label}' gone at capture time");
    }
    failures.push("capture failed");
}

fn monitor_crop(x: i32, y: i32, w: u32, h: u32) -> Option<image::RgbaImage> {
    for monitor in xcap::Monitor::all().unwrap_or_default() {
        let full = monitor.capture_image().ok()?;
        let ix = x.max(0) as u32;
        let iy = y.max(0) as u32;
        let iw = w.min(full.width().saturating_sub(ix));
        let ih = h.min(full.height().saturating_sub(iy));
        if iw == 0 || ih == 0 {
            return None;
        }
        return Some(image::imageops::crop_imm(
            &full, ix, iy, iw, ih,
        ).to_image());
    }
    None
}
