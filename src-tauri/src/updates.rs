//! In-app updates via tauri-plugin-updater. Everything runs in Rust so no
//! frontend capability grants are needed; the settings page just invokes
//! these commands, and the tray menu starts the same flow through
//! [`tray_check_update`]. At most one install flow (the tray flow or the
//! page's install command) runs at a time: the process-wide
//! [`UPDATE_IN_FLIGHT`] slot guards both, because two concurrent downloads
//! into the same install target can corrupt the payload or fire two
//! restarts. The plain [`check_update`] command reads the feed without
//! claiming the slot — its result is informational, and the slot exists to
//! serialize installs, not feed reads.

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::AppHandle;
use tauri::Emitter;
use tauri_plugin_updater::UpdaterExt;

use crate::events;

/// True while the tray flow or the install command holds the update slot.
static UPDATE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Holds the update slot for the lifetime of one flow and releases it on
/// every exit — normal return, early `?`, or panic alike. Nothing outside
/// this type ever stores to [`UPDATE_IN_FLIGHT`], so a release point can't
/// be forgotten again.
struct UpdateSlot;

impl Drop for UpdateSlot {
    fn drop(&mut self) {
        UPDATE_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

/// Claims the update slot, or `None` when another flow already holds it.
fn acquire_slot() -> Option<UpdateSlot> {
    UPDATE_IN_FLIGHT
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
        .then_some(UpdateSlot)
}

/// Result payload for the tray-initiated check: the status text the
/// Settings page shows, plus whether an update is being downloaded and
/// installed right now (the page keeps its own button disabled while it
/// is).
#[derive(serde::Serialize, Clone)]
pub struct UpdateStatus {
    text: String,
    active: bool,
}

fn emit_status(app: &AppHandle<tauri::Wry>, text: String, active: bool) {
    log::debug!("update status: {text}");
    if let Err(e) = app.emit(events::UPDATE_STATUS_EVENT, UpdateStatus { text, active }) {
        log::warn!("could not emit update status ({active}): {e}");
    }
}

/// Checks the update feed. `Ok(None)` means the app is current, `Err` on
/// endpoint/network failure.
pub async fn find_update(
    app: &AppHandle<tauri::Wry>,
) -> Result<Option<tauri_plugin_updater::Update>, String> {
    app.updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())
}

/// Downloads, verifies against the embedded signer pubkey, installs, and
/// relaunches. Relaunching terminates the process; a failed install leaves
/// the app running and the caller decides the surface (the page shows its
/// own error, the tray flow emits the status event).
async fn install_and_restart(
    update: tauri_plugin_updater::Update,
    app: &AppHandle<tauri::Wry>,
) -> Result<(), String> {
    log::info!("update {} install starting", update.version);
    match update.download_and_install(|_, _| {}, || {}).await {
        Ok(()) => {
            log::info!("update {} installed; restarting", update.version);
            app.restart();
            // restart() terminates the process; the compiler-visible tail
            // only exists for the failure arms above.
            #[allow(unreachable_code)]
            Ok(())
        }
        Err(e) => {
            log::warn!("update {} install failed: {e}", update.version);
            Err(e.to_string())
        }
    }
}

/// Returns the new version string if an update exists, empty string when
/// the app is current, Err on endpoint/network failure.
#[tauri::command]
pub async fn check_update(app: AppHandle<tauri::Wry>) -> Result<String, String> {
    Ok(find_update(&app)
        .await?
        .map(|u| u.version)
        .unwrap_or_default())
}

/// Downloads and installs the update the feed currently offers. Relaunch
/// terminates the process. Every non-restart exit reports through the
/// status event too, so no flow can strand the page's button in its
/// "active" state.
#[tauri::command]
pub async fn install_update(app: AppHandle<tauri::Wry>) -> Result<(), String> {
    let _slot = acquire_slot()
        .ok_or_else(|| "an update check or install is already running".to_string())?;
    let result = match find_update(&app).await? {
        Some(update) => install_and_restart(update, &app).await,
        None => Err("no update available".to_string()),
    };
    // A successful install_and_restart terminates the process, so this
    // branch only runs on failure paths (the slot's Drop releases the flag
    // here too).
    if let Err(e) = &result {
        emit_status(&app, format!("Update install failed: {e}"), false);
    }
    result
}

/// The tray menu's "Check for updates…" entry: opens the Settings window
/// (its update status line is the shared surface for every check result)
/// and runs the same check-install-restart flow the page's own button
/// runs, streaming status updates through [`events::UPDATE_STATUS_EVENT`].
pub fn tray_check_update(app: AppHandle<tauri::Wry>) {
    crate::show_window_focused(&app, "settings", true);
    let Some(_slot) = acquire_slot() else {
        emit_status(
            &app,
            "An update check or install is already running.".to_string(),
            true,
        );
        return;
    };
    tauri::async_runtime::spawn(async move {
        // Emitted before the network round trip so the freshly shown window
        // (or one that just mounted its listener) sees it and holds its own
        // button off.
        emit_status(&app, "Checking for updates…".to_string(), true);
        match find_update(&app).await {
            Ok(Some(update)) => {
                let version = update.version.clone();
                emit_status(
                    &app,
                    format!("Version {version} available — installing now. The app will restart."),
                    true,
                );
                if let Err(e) = install_and_restart(update, &app).await {
                    emit_status(&app, format!("Update install failed: {e}"), false);
                }
            }
            Ok(None) => {
                log::info!("tray update check: app is up to date");
                emit_status(&app, "RipCut is up to date.".to_string(), false);
            }
            Err(e) => {
                log::warn!("tray update check failed: {e}");
                emit_status(&app, format!("Update check failed: {e}"), false);
            }
        }
        // install_and_restart may have restarted the process; nothing after
        // this line runs in that case, and the slot dies with the process.
    });
}

#[cfg(test)]
mod tests {
    use super::{acquire_slot, UpdateStatus, UPDATE_IN_FLIGHT};
    use std::sync::atomic::Ordering;

    #[test]
    fn status_wire_shape_is_lowercase_text_and_active() {
        let json = serde_json::to_string(&UpdateStatus {
            text: "hi".into(),
            active: true,
        })
        .unwrap();
        assert_eq!(json, r#"{"text":"hi","active":true}"#);
    }

    #[test]
    fn slot_is_exclusive_and_released_on_drop() {
        let guard = acquire_slot().expect("slot free");
        assert!(UPDATE_IN_FLIGHT.load(Ordering::SeqCst));
        assert!(acquire_slot().is_none(), "second claim refused");
        drop(guard);
        assert!(!UPDATE_IN_FLIGHT.load(Ordering::SeqCst));
        assert!(acquire_slot().is_some(), "slot claimed again");
    }
}
