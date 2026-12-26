//! Canonical event names for every emit/listen pair. The frontend listens
//! on these exact strings, so emitting under a different constant would be
//! silent drift; both sides resolve one definition.

pub const VIEW_EVENT: &str = "view-updated";

/// Progress and result text for update checks the tray menu starts. The
/// Settings page renders the payload in its update status line.
pub const UPDATE_STATUS_EVENT: &str = "update-status";

/// Live dictation state with `stage` naming what happened (recording,
/// stopping, transcribing, delivered, discarded, cancelled, or error)
/// and an optional `error` string. The dictation pill slice consumes
/// this event; until then it stays the visible surface for capture and
/// transport failures (mic TCC denial degrades to this event plus a log
/// line, never a crash).
pub const DICTATION_STATE_EVENT: &str = "dictation-state";

/// Live mic level (RMS, 0.0..1.0) sampled ~30x/s while a take records.
/// The dictation pill's waveform consumes it; throttled inside the capture
/// callback so the audio-hot path stays cheap.
pub const DICTATION_LEVEL_EVENT: &str = "dictation-level";

/// The dictation history panel just became visible (#200): the webview
/// re-reads the store through `dictation_history` on it, so an open is
/// always fresh (the panel loads while hidden at startup and hide/close
/// never reloads otherwise — a reopened panel would show a drained past).
pub const PANEL_SHOWN_EVENT: &str = "panel-shown";
