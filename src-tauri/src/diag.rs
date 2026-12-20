//! One shared append-file diagnostic logger. Every ripcut component writes
//! plain text lines to its own file under the app data dir; this module owns
//! the timestamp format, the path resolution and the append mechanics for
//! all of them, so log behavior stays identical across components.

use std::io::Write;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

/// Debug log used by the in-process components (executor, paste bridge, setup).
pub const DEBUG_LOG_FILE: &str = "ripcut-debug.log";
/// Panic hook output, so background threads (rdev listener, paste bridge)
/// surface crashes that would otherwise vanish with the process.
pub const PANIC_LOG_FILE: &str = "ripcut-panics.log";

fn timestamp() -> String {
    chrono::Local::now().format("%H:%M:%S%.3f").to_string()
}

pub fn timestamped(message: &str) -> String {
    format!("[{}] {}", timestamp(), message)
}

/// Appends one preformatted line (no timestamps added). Use directly only
/// for log formats that differ from the standard timestamped one (the hook
/// daemon's epoch-prefixed lines).
pub fn append(dir: &Path, file: &str, line: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(file))
    {
        let _ = writeln!(file, "{}", line);
    }
}

/// Appends one preformatted line to a complete path (no timestamps added).
pub fn append_path(path: &Path, line: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{}", line);
    }
}

/// The platform profile root's ripcut app data dir, for code without an
/// AppHandle (hook threads, tap thread, panic hook). Windows resolves its
/// profile root under $APPDATA; macOS mirrors the Tauri app data dir
/// (~/Library/Application Support/<identifier>), matching APP_DATA in the
/// e2e drivers so tap/panic logs ship in the same artifact as the store.
pub fn env_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|base| {
            PathBuf::from(base)
                .join("Library")
                .join("Application Support")
                .join("app.ripcut.desktop")
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Linux mirrors the Tauri app data dir (the XDG data home; the
        // env-var form only counts when absolute, per spec) so every
        // component's debug file lands in the same artifact directory as
        // stores.json.
        #[cfg(target_os = "linux")]
        {
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join("app.ripcut.desktop"))
                .or_else(|| {
                    std::env::var_os("HOME")
                        .map(|h| PathBuf::from(h).join(".local/share/app.ripcut.desktop"))
                })
                .or_else(|| {
                    std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("app.ripcut.desktop"))
                })
        }
        #[cfg(not(target_os = "linux"))]
        {
            std::env::var_os("APPDATA")
                .or_else(|| std::env::var_os("HOME"))
                .map(|base| PathBuf::from(base).join("app.ripcut.desktop"))
        }
    }
}

/// Timestamped debug line into the Tauri-managed app data dir.
pub fn app_log(app: &AppHandle, message: &str) {
    if let Ok(dir) = app.path().app_data_dir() {
        let _ = std::fs::create_dir_all(&dir);
        append(&dir, DEBUG_LOG_FILE, &timestamped(message));
    }
}

/// Timestamped debug line without an AppHandle (hook threads, singleton
/// guard), on any platform that can resolve the profile root.
pub fn env_log(message: &str) {
    if let Some(dir) = env_dir() {
        let _ = std::fs::create_dir_all(&dir);
        append(&dir, DEBUG_LOG_FILE, &timestamped(message));
    }
}

/// Timestamped tap diagnostic line. Falls back to /tmp when no profile
/// root resolves (headless SSH sessions on the test Mac).
#[cfg(target_os = "macos")]
pub fn tap_log(line: &str) {
    let dir = env_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    let _ = std::fs::create_dir_all(&dir);
    append(&dir, TAP_LOG_FILE, &timestamped(line));
}

/// The macOS event-tap ground-truth file name (keyhook_macos tap threads).
#[cfg(target_os = "macos")]
pub const TAP_LOG_FILE: &str = "ripcut-tap.log";

pub fn panic_path() -> Option<PathBuf> {
    env_dir().map(|dir| dir.join(PANIC_LOG_FILE))
}
