//! The dictation history panel window (#200): a regular (decorated,
//! resizable, closable) window opened from the tray, listing every
//! dictation take day-grouped with its per-item actions. The window is
//! built and owned Rust-side (the pill's reason: the macOS config
//! replaces the whole `app.windows` array, so a config-side window would
//! silently lose its mac entry), hidden from startup until the tray item
//! shows it — close means hide, the app lives in the tray.
//!
//! Mutations route through the dictation store's own surfaces (delete
//! drops the entry and its audio; clear-all drains every entry and
//! artifact; re-transcribe re-runs the saved WAV through the transport).
//! Every mutation re-syncs the tray's resend item through the store-drain
//! path (`tray_resend_available` reads `has_last`), and every mutation and
//! render lands a receipt line — the e2e view-receipt chain reads these
//! (`panel rendered: …`, `panel mutation: …`, `panel re-transcribe: …`).

use tauri::State;
use tauri::{AppHandle, WebviewUrl, WebviewWindowBuilder, Wry};

use crate::dictation::DictationState;
use crate::dictation::store::DictationEntry;

pub const PANEL_LABEL: &str = "panel";
pub const PANEL_TITLE: &str = "RipCut Dictation History";
pub const PANEL_WIDTH: f64 = 460.0;
pub const PANEL_HEIGHT: f64 = 620.0;

/// Creates the panel webview, hidden. macOS/Linux build visible then hide
/// pre-event-loop: a hidden-built window never maps when later shown there
/// (the Linux GTK mapping fact the pill dodges too). Windows builds
/// hidden at creation: a visible-then-hide build maps the window for a
/// frame before the hide lands, flashing a small empty window at every
/// app launch (the settings window proves hidden-built windows show
/// fine on Windows).
pub fn create(app: &AppHandle<Wry>) {
    let builder = WebviewWindowBuilder::new(app, PANEL_LABEL, WebviewUrl::default())
        .title(PANEL_TITLE)
        .inner_size(PANEL_WIDTH, PANEL_HEIGHT)
        .min_inner_size(380.0, 320.0)
        .resizable(true);
    #[cfg(target_os = "windows")]
    let builder = builder.visible(false);
    let window = match builder.build() {
        Ok(window) => window,
        Err(e) => {
            log::error!("panel window build failed: {e}");
            return;
        }
    };
    if let Err(e) = window.hide() {
        log::error!("panel initial hide failed: {e}");
    }
}

/// The tray-opened reveal: centered on first show like the settings
/// window's app-launch style reveal, then focused.
pub fn show(app: &AppHandle<Wry>) {
    crate::show_window_focused(app, PANEL_LABEL, true);
}

/// The panel's frontend log seam — one line per render receipt and
/// dispatched gesture, mirroring the pill's.
#[tauri::command]
pub fn panel_log(app: AppHandle, message: String) {
    crate::diag::app_log(&app, &message);
}

/// The panel's render receipt (the e2e view-receipt chain): the page
/// reports the settled list shape; the command stamps the tree's Cargo
/// version, exactly like report_view and report_pill — on a release run
/// the build stamps package_info with the tag while the tree still holds
/// the pre-sync version, so a stamped receipt can never match the
/// version the e2e driver reads from the checkout's package.json.
#[tauri::command]
pub fn dictation_panel_report(
    app: AppHandle,
    entries: usize,
    groups: usize,
    discarded_shown: bool,
) {
    let version = env!("CARGO_PKG_VERSION").to_string();
    crate::diag::app_log(
        &app,
        &format!(
            "panel rendered: entries={entries} groups={groups} discarded={} app={version}",
            if discarded_shown { "shown" } else { "hidden" }
        ),
    );
}

/// The panel's list: every entry, oldest first; the frontend owns the
/// Show-Discarded filter and the day grouping (the store's contract).
#[tauri::command]
pub fn dictation_history(state: State<'_, DictationState>) -> Vec<DictationEntry> {
    state.history()
}

/// What a mutation command reports back: what moved and how many rows
/// remain, so the page can render the honest outcome.
#[derive(serde::Serialize)]
pub struct PanelMutation {
    pub removed: bool,
    pub remaining: usize,
    pub audio_failed: usize,
}

/// Delete one entry (id came from the page's list). A missing id is
/// `removed=false`, not an error — the page's list may be stale.
pub fn delete_entry_through(
    app: &AppHandle<Wry>,
    state: &State<'_, DictationState>,
    id: u64,
) -> PanelMutation {
    let (removed, audio_failed) = state.delete_entry(id);
    crate::tray_resend_available(app);
    let remaining = state.history().len();
    crate::diag::app_log(
        app,
        &format!(
            "panel mutation: delete id={id} removed={removed} remaining={remaining} audio_failed={audio_failed}"
        ),
    );
    PanelMutation {
        removed,
        remaining,
        audio_failed,
    }
}

#[tauri::command]
pub fn dictation_panel_delete(
    app: AppHandle<Wry>,
    state: State<'_, DictationState>,
    id: u64,
) -> PanelMutation {
    delete_entry_through(&app, &state, id)
}

/// What clear-all reports: how many entries drained.
#[derive(serde::Serialize)]
pub struct PanelClear {
    pub removed: usize,
    pub audio_failed: usize,
}

/// Clear all entries: the store drain the tray sync follows.
pub fn clear_through(app: &AppHandle<Wry>, state: &State<'_, DictationState>) -> PanelClear {
    let (removed, audio_failed) = state.clear_all();
    crate::tray_resend_available(app);
    crate::diag::app_log(
        app,
        &format!("panel mutation: clear removed={removed} audio_failed={audio_failed}"),
    );
    PanelClear {
        removed,
        audio_failed,
    }
}

#[tauri::command]
pub fn dictation_panel_clear(app: AppHandle<Wry>, state: State<'_, DictationState>) -> PanelClear {
    clear_through(&app, &state)
}

/// The re-transcribe result: the entry's new text (its identity carries).
#[derive(serde::Serialize)]
pub struct PanelRetranscribe {
    pub text: String,
}

/// Re-transcribe one entry's saved audio: endpoint first (an unconfigured
/// endpoint refuses before any network reach), then the store's saved WAV,
/// then the transport, then the in-place rewording. Failure (expired/gone
/// audio, transport error) is an `Err` the page renders on the item —
/// one click is one attempt, there is no retry loop.
pub async fn retranscribe_through(
    app: &AppHandle<Wry>,
    state: &State<'_, DictationState>,
    id: u64,
) -> Result<PanelRetranscribe, String> {
    let transport = crate::dictation::prepare_transport(app)?;
    let cleanup = crate::dictation::prepare_cleanup(app);
    crate::diag::app_log(app, &format!("panel re-transcribe: entry={id} started"));
    match state.retranscribe(&transport, &cleanup, id).await {
        Ok(text) => {
            crate::tray_resend_available(app);
            crate::diag::app_log(app, &format!("panel re-transcribe: entry={id} ok"));
            Ok(PanelRetranscribe { text })
        }
        Err(e) => {
            crate::diag::app_log(app, &format!("panel re-transcribe: entry={id} failed: {e}"));
            Err(e)
        }
    }
}

#[tauri::command]
pub async fn dictation_panel_retranscribe(
    app: AppHandle<Wry>,
    state: State<'_, DictationState>,
    id: u64,
) -> Result<PanelRetranscribe, String> {
    retranscribe_through(&app, &state, id).await
}
