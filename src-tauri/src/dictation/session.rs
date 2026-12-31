//! The take session (glossary: "take session"): the one authority on
//! which take's stage may paint. Every stage emit for a take crosses one
//! seam here — staleness is decided once, then the payload and the
//! dismissal dispatch follow as a consequence. No other module re-derives
//! whether a stage event is current, and the frontend mirrors nothing:
//! it renders every stage it receives.

use tauri::{AppHandle, Emitter, Manager, Wry};

use crate::dictation::DictationState;
use crate::dictation::stage::{TakeStage, stale_emit};
use crate::events;

/// One stale-checked stage emit: paints `stage` for the take `token`
/// identifies, or suppresses it when a newer take owns the pill by the
/// time the stage lands. Returns whether the stage painted.
///
/// The decision runs here once, on the stream side: a take's late result
/// (delivered, discarded, an error) never paints over or schedules a
/// dismissal under the pill a newer take owns. The payload rides
/// (`DICTATION_STATE_EVENT`), the receipt line follows, and a terminal
/// stage schedules its own pill hide through the dismissal windows the
/// stage enum owns.
pub fn paint(
    app: &AppHandle<Wry>,
    token: Option<u64>,
    stage: TakeStage,
    error: Option<&str>,
) -> bool {
    let live = app.state::<DictationState>().live_token();
    if let Err(live_token) = stale_emit(token, live) {
        log::info!(
            "dictation: {stage} emit from take {token:?} suppressed (take {live_token} is live)"
        );
        return false;
    }
    emit(app, token, stage, error);
    if stage.is_terminal() {
        crate::pill::dismiss_on_stage(app, stage);
    }
    true
}

/// The stage payload (events.rs): the stage name, the generation token of
/// the take that reported it (nullable — pre-take stages like a failed
/// start carry none), the stage's error where one exists, and its
/// terminality. One shape for every dictation action; the contract test
/// pins it. Each emit also logs a timestamped receipt line
/// (`dictation stage: <stage>` with the token when known) beside the
/// pill's render receipt (`pill rendered: stage=<stage>`), so the e2e
/// drivers measure the event→render flip from one file.
fn emit(app: &AppHandle<Wry>, token: Option<u64>, stage: TakeStage, error: Option<&str>) {
    let payload = serde_json::json!({
        "stage": stage,
        "error": error,
        "token": token,
        "terminal": stage.is_terminal(),
    });
    if let Err(e) = app.emit(events::DICTATION_STATE_EVENT, payload) {
        log::error!("dictation-state emit failed: {e}");
    }
    match token {
        Some(token) => {
            crate::diag::app_log(app, &format!("dictation stage: {stage} (token={token})"))
        }
        None => crate::diag::app_log(app, &format!("dictation stage: {stage}")),
    }
}

/// The release execution: the full stop choreography the hotkey release,
/// the tray toggle, and the pill's click-to-stop share. Spawned on the
/// async runtime (the transcribe + delivery path awaits).
///
/// The token is the take identity every stage carries: a late result from
/// THIS take must never paint over the pill a newer take owns, so every
/// stage below crosses `paint`, which drops it when a different take is
/// live by the time the result lands.
pub fn release(app: &AppHandle<Wry>) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = handle.state::<DictationState>();
        // The latch can outrun reality (a failed start leaves no take);
        // a release with nothing live stays silent instead of erroring
        // twice for one failure.
        if !state.is_recording() {
            log::info!("dictation: release with no live take (nothing to stop)");
            return;
        }
        let token = state.live_token();
        paint(&handle, token, TakeStage::Stopping, None);
        let outcome = crate::dictation::release_take_and_deliver(&handle, &state).await;
        let _ = report_outcome(&handle, token, outcome).await;
    });
}

/// The outcome → terminal-stage leg both stop paths share (the hotkey
/// release and the 5-minute auto-stop): the take's result paints across
/// the same seam, token-tagged, and an error maps to its own stage.
/// Returned to the caller so `auto_stop`'s command surface keeps its
/// `Result<(), String>` read.
pub async fn report_outcome(
    app: &AppHandle<Wry>,
    token: Option<u64>,
    outcome: Result<crate::dictation::TakeOutcome, String>,
) -> Result<(), String> {
    match outcome {
        Ok(crate::dictation::TakeOutcome::Delivered(_)) => {
            paint(app, token, TakeStage::Delivered, None);
        }
        Ok(crate::dictation::TakeOutcome::Discarded {
            reason,
            capture_failure,
        }) => {
            // a broken capture route (stream error) is an error the
            // user must see — especially when the default device is
            // the route that broke; a silent take stays the quiet
            // discard it is
            if capture_failure {
                log::error!("dictation capture failed: {reason}");
                paint(app, token, TakeStage::Error, Some(&reason));
            } else {
                log::info!("dictation take discarded ({reason})");
                paint(app, token, TakeStage::Discarded, None);
            }
        }
        Err(e) => {
            log::error!("dictation stop/transcribe failed: {e}");
            let stage = if crate::dictation::transport::server_unavailable(&e) {
                TakeStage::Unavailable
            } else {
                TakeStage::Error
            };
            paint(app, token, stage, Some(&e));
        }
    }
    Ok(())
}

/// The cancel execution: the discard gesture the pill's ✕ and the hotkey
/// cancel share. A cancel with nothing live (a release already in flight)
/// is a no-op: emitting `cancelled` after `stopping` would flip the pill
/// backwards through its stages.
pub fn cancel(app: &AppHandle<Wry>) {
    let state = app.state::<DictationState>();
    if !state.is_recording() {
        log::info!("dictation: cancel with no live take (nothing to cancel)");
        return;
    }
    // the token read before cancel_take is the take's identity: cancel
    // invalidates the generation, so the live token would read None after
    let token = state.live_token();
    state.cancel_take();
    log::info!("dictation take cancelled (discard gesture)");
    paint(app, token, TakeStage::Cancelled, None);
}
