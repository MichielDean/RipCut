//! In-app updates via tauri-plugin-updater. Everything runs in Rust so no
//! frontend capability grants are needed; the settings page just invokes
//! these commands.

use tauri::AppHandle;
use tauri_plugin_updater::UpdaterExt;

/// Returns the new version string if an update exists, empty string when
/// the app is current, Err on endpoint/network failure.
#[tauri::command]
pub async fn check_update(app: AppHandle<tauri::Wry>) -> Result<String, String> {
    let update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    Ok(update.map(|u| u.version).unwrap_or_default())
}

/// Downloads, verifies against the embedded signer pubkey, installs, and
/// relaunches. Relaunching terminates the process.
#[tauri::command]
pub async fn install_update(app: AppHandle<tauri::Wry>) -> Result<(), String> {
    let mut update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no update available".to_string())?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| e.to_string())?;
    log::info!("update {} installed; restarting", update.version);
    app.restart();
    #[allow(unreachable_code)]
    Ok(())
}
