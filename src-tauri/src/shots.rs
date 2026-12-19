//! `ripcut --shots [outdir]`: launches the real app UI, walks every screen,
//! and captures each window as PNG. Serves three consumers:
//! 1. test suites — refreshed on every full run, so shots double as a
//!    visual record of what the UI actually looked like at that commit
//! 2. release sign-off reports — attach the run's shots so a human sees
//!    the real rendering before approving
//! 3. marketing — shots live committed in the repo under screenshots/
//!
//! Output layout: <outdir>/<os>-<state>.png. A `manifest.json` next to the
//! PNGs records the os and one human description per shot, so report
//! generators downstream (CI summary, gallery) label every image without
//! hardcoding shot names anywhere else. Exits 0 when all shots saved,
//! 1 when any window could not be captured.

use std::path::PathBuf;
use std::time::Duration;

use tauri::{LogicalSize, Manager};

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

/// One successfully captured shot: file name and the human caption /
/// description consumed by report and gallery generators.
#[derive(serde::Serialize)]
struct ShotManifestEntry {
    // File name inside the os directory, e.g. "bezel-history.png".
    file: String,
    // Short human title, e.g. "Bezel — clipboard history".
    caption: String,
    // What the viewer is looking at, in ordinary words.
    description: String,
}

/// Per-run manifest written as <outdir>/<os>/manifest.json.
#[derive(serde::Serialize)]
struct ShotManifest {
    os: String,
    shots: Vec<ShotManifestEntry>,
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
    let mut manifest_shots: Vec<ShotManifestEntry> = Vec::new();

    // 1. Bezel — history view
    if !show_main(app) {
        failures.push("main window show");
    }
    // Pin the geometry: some runner webviews ignore config sizes, leaving
    // the bezel at the 800x600 fallback and bleeding list rows past the edge.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_size(LogicalSize::new(500.0_f64, 240.0_f64));
    }
    crate::emit_view(app, &state);
    println!("shots: showing history view");
    sleep(1500);
    capture_shot(
        app,
        &dir,
        ShotSpec {
            window_label: "main",
            title: "RipCut",
            file_name: "bezel-history.png",
            caption: "Bezel — clipboard history",
            description: "The bezel over the desktop, showing the newest clipboard items \
             with the first position selected. This is the view you see right \
             after opening the chord: history items 1-10, keyboard hints in the \
             footer, favorites tinted yellow where the store carries them.",
        },
        &mut failures,
        &mut manifest_shots,
    );

    // Empty-bezel regression gate: the frontend invokes `get_view` once
    // during wiring, after its event listener is registered. Zero calls by
    // capture time means the webview IPC chain broke before the view ever
    // loaded (e.g. a missing capability file denies `plugin:event|listen`
    // and the await throws before the invoke) — the bezel then renders
    // counter 0/0 with the placeholder while the Rust state holds items.
    if failures.is_empty()
        && crate::executor::GET_VIEW_CALLS.load(std::sync::atomic::Ordering::Relaxed) == 0
    {
        failures.push("bezel frontend never invoked get_view: its view wiring broke (check src-tauri/capabilities and the frontend listen/invoke chain)");
    }

    // 2. Bezel — search
    let _ = state.toggle_search();
    for ch in "depl".chars() {
        let _ = state.push_search_char(ch);
    }
    crate::emit_view(app, &state);
    sleep(1500);
    capture_shot(
        app,
        &dir,
        ShotSpec {
            window_label: "main",
            title: "RipCut",
            file_name: "bezel-search.png",
            caption: "Bezel — search filter",
            description: "The bezel with the search field active and the query \"depl\" typed. \
             The list is reduced to entries matching the query, so this shot \
             demonstrates live filtering while the chord is still held.",
        },
        &mut failures,
        &mut manifest_shots,
    );
    state.clear_search();

    // 3. Bezel — favorites
    let _ = state.toggle_store();
    crate::emit_view(app, &state);
    sleep(1500);
    capture_shot(
        app,
        &dir,
        ShotSpec {
            window_label: "main",
            title: "RipCut",
            file_name: "bezel-favorites.png",
            caption: "Bezel — favorites store",
            description: "The bezel switched to the favorites store (toggled with F): only \
             starred items are listed and the panel carries the yellow-tinted \
             favorites styling. Reached with Shift+F from any item.",
        },
        &mut failures,
        &mut manifest_shots,
    );
    let _ = state.toggle_store(); // back to history

    // 4. Settings window (created hidden: center, show, and give the GTK
    // window time to realize before capture). On CI runners a web content
    // process crash can detach the window from the manager — recreate it.
    // The bezel is alwaysOnTop: hide it so it cannot photobomb the shot.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    if let Some(window) = app.get_webview_window("settings") {
        let shown = window
            .set_size(LogicalSize::new(420.0_f64, 360.0_f64))
            .ok()
            .and(window.center().ok())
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
    capture_shot(
        app,
        &dir,
        ShotSpec {
            window_label: "settings",
            title: "RipCut Settings",
            file_name: "settings.png",
            caption: "Settings window",
            description: "The preferences window: press-to-record inputs for the main, prev \
             and next chords, the move-pasted-to-top toggle, and the update \
             check. Config changes apply live.",
        },
        &mut failures,
        &mut manifest_shots,
    );

    let manifest = ShotManifest {
        os: os.to_string(),
        shots: manifest_shots,
    };
    if let Err(e) = std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)
            .expect("manifest serialization is infallible with owned strings"),
    ) {
        log::error!("shots: cannot write manifest.json: {e}");
        failures.push("manifest write");
    }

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

/// Saves the shot and records its manifest entry; returns whether the file
/// actually landed on disk.
fn save_and_record(
    image: image::RgbaImage,
    path: &std::path::Path,
    file_name: &str,
    caption: &str,
    description: &str,
    shots: &mut Vec<ShotManifestEntry>,
) -> bool {
    match image.save(path) {
        Ok(()) => {
            println!("shots: saved {}", path.display());
            shots.push(ShotManifestEntry {
                file: file_name.to_string(),
                caption: caption.to_string(),
                description: description.to_string(),
            });
            true
        }
        Err(e) => {
            log::error!("shots: save {path:?}: {e}");
            false
        }
    }
}

/// One screen's capture identity: which window, how it is titled, which
/// file it writes, and the manifest copy. The output directory and the
/// shared failure/manifest lists stay sweep-level parameters.
struct ShotSpec<'a> {
    window_label: &'a str,
    title: &'a str,
    file_name: &'a str,
    caption: &'a str,
    description: &'a str,
}

/// Capture a window as PNG, saving to `<dir>/<spec.file_name>`. Tries
/// window-by-title capture first (Windows, macOS: real session with a
/// window manager). On the Linux Xvfb test display no window manager
/// publishes the EWMH client list, so a monitor-capture cropped to the
/// window's own bounds is the fallback. On success the shot's caption and
/// description are appended to `shots` so the manifest written by
/// capture_all stays in sync with what is on disk.
fn capture_shot(
    app: &tauri::AppHandle<tauri::Wry>,
    dir: &std::path::Path,
    spec: ShotSpec,
    failures: &mut Vec<&'static str>,
    shots: &mut Vec<ShotManifestEntry>,
) {
    let ShotSpec {
        window_label,
        title,
        file_name,
        caption,
        description,
    } = spec;
    let path = dir.join(file_name);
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
            Ok(image) => {
                if save_and_record(image, &path, file_name, caption, description, shots) {
                    return;
                }
            }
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
                    pos.x,
                    pos.y,
                    size.width,
                    size.height
                );
                match monitor_crop(pos.x, pos.y, size.width, size.height) {
                    Some(image) => {
                        if save_and_record(image, &path, file_name, caption, description, shots) {
                            return;
                        }
                    }
                    None => log::error!("shots: monitor crop produced nothing for {title}"),
                }
            }
            (Err(e), _) | (_, Err(e)) => log::error!("shots: {title} bounds: {e}"),
        }
    } else {
        log::error!("shots: window '{window_label}' gone at capture time");
    }
    failures.push("capture failed");
}

fn monitor_crop(x: i32, y: i32, w: u32, h: u32) -> Option<image::RgbaImage> {
    if let Some(monitor) = xcap::Monitor::all().unwrap_or_default().into_iter().next() {
        let full = monitor.capture_image().ok()?;
        let ix = x.max(0) as u32;
        let iy = y.max(0) as u32;
        let iw = w.min(full.width().saturating_sub(ix));
        let ih = h.min(full.height().saturating_sub(iy));
        if iw == 0 || ih == 0 {
            return None;
        }
        return Some(image::imageops::crop_imm(&full, ix, iy, iw, ih).to_image());
    }
    None
}
