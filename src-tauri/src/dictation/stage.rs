//! The take session's stages (glossary: "stage"): the closed set of points
//! one dictation take passes through, each terminal stage's dismissal
//! timing, and the staleness decision that lives with the set. The stage
//! vocabulary has this one owner; the frontend's copy is pinned to this
//! enum by the contract test.

use std::time::Duration;

/// How long each terminal stage stays on screen before the window hides.
const DISMISS_DELIVERED: Duration = Duration::from_millis(1300);
const DISMISS_ERROR: Duration = Duration::from_millis(4000);
const DISMISS_DISCARDED: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TakeStage {
    Recording,
    Stopping,
    Delivered,
    Discarded,
    Cancelled,
    /// The server-not-responding state (the transport's bounded retry ran
    /// its cooldown/backoff inside; the stage is the face of it, #187).
    Unavailable,
    Error,
}

impl TakeStage {
    /// The wire/log name, matching the serde rename (also the e2e drivers'
    /// `dictation stage: <stage>` receipt vocabulary).
    pub fn name(&self) -> &'static str {
        match self {
            TakeStage::Recording => "recording",
            TakeStage::Stopping => "stopping",
            TakeStage::Delivered => "delivered",
            TakeStage::Discarded => "discarded",
            TakeStage::Cancelled => "cancelled",
            TakeStage::Unavailable => "unavailable",
            TakeStage::Error => "error",
        }
    }

    /// How long the pill stays visible once this stage renders before the
    /// window hides. Live stages keep the pill up: the take itself is the
    /// lifetime.
    pub fn dismissal(&self) -> Option<Duration> {
        match self {
            TakeStage::Delivered => Some(DISMISS_DELIVERED),
            TakeStage::Error => Some(DISMISS_ERROR),
            // the unavailable cooldown stays past the error window: the
            // backoff already ran, the pill is what the user sees of it
            TakeStage::Unavailable => Some(Duration::from_millis(8000)),
            // a discard or cancel vanishes at once
            TakeStage::Discarded | TakeStage::Cancelled => Some(DISMISS_DISCARDED),
            TakeStage::Recording | TakeStage::Stopping => None,
        }
    }

    /// A terminal stage: the take's outcome is written (or written off);
    /// consumers of the stage stream reload from it. New stages must
    /// declare their terminality here — the stage-stream payload carries
    /// it, so a forgotten declaration silently drops reloads.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TakeStage::Delivered
                | TakeStage::Discarded
                | TakeStage::Cancelled
                | TakeStage::Unavailable
                | TakeStage::Error
        )
    }
}

impl std::fmt::Display for TakeStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Whether an ended take's result may still emit: it goes through when
/// nothing is live (no one to paint over), and when the live take is the
/// one that just ended (the supersede race lost, the release already
/// landed). It also holds for take-less emissions — a failed or
/// unconfigured start carries no token, and an error with no take behind
/// it never paints over the pill a live take owns. A different live take
/// means the pill belongs to it — Err carries the live token for the
/// log. Pure decision; the session's stage emits consult it with
/// `DictationState::live_token`.
pub fn stale_emit(ended: Option<u64>, live: Option<u64>) -> Result<(), u64> {
    match live {
        None => Ok(()),
        Some(live) => match ended {
            Some(token) if token == live => Ok(()),
            _ => Err(live),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissal_windows_match_stage_semantics() {
        assert_eq!(TakeStage::Recording.dismissal(), None);
        assert_eq!(TakeStage::Stopping.dismissal(), None);
        assert_eq!(TakeStage::Delivered.dismissal(), Some(DISMISS_DELIVERED));
        assert_eq!(TakeStage::Error.dismissal(), Some(DISMISS_ERROR));
        assert_eq!(
            TakeStage::Unavailable.dismissal(),
            Some(Duration::from_millis(8000))
        );
        assert_eq!(TakeStage::Discarded.dismissal(), Some(DISMISS_DISCARDED));
        assert_eq!(TakeStage::Cancelled.dismissal(), Some(DISMISS_DISCARDED));
    }

    #[test]
    fn the_terminal_set_is_the_reload_set() {
        // every stage with a dismissal is terminal: consumers key reloads
        // off the payload's terminal flag, so the two readings of the same
        // stages must agree
        for stage in [
            TakeStage::Delivered,
            TakeStage::Discarded,
            TakeStage::Cancelled,
            TakeStage::Unavailable,
            TakeStage::Error,
        ] {
            assert!(stage.is_terminal());
        }
        assert!(!TakeStage::Recording.is_terminal());
        assert!(!TakeStage::Stopping.is_terminal());
    }

    #[test]
    fn serializes_to_the_wire_names() {
        // the frontend and the e2e receipts read these exact strings
        assert_eq!(
            serde_json::to_string(&TakeStage::Delivered).unwrap(),
            "\"delivered\""
        );
        assert_eq!(
            serde_json::to_string(&TakeStage::Unavailable).unwrap(),
            "\"unavailable\""
        );
    }

    #[test]
    fn a_late_result_from_an_older_take_is_suppressed() {
        assert_eq!(stale_emit(Some(1), Some(2)), Err(2));
    }

    #[test]
    fn results_go_through_for_the_current_or_absent_take() {
        assert!(stale_emit(Some(2), Some(2)).is_ok());
        assert!(stale_emit(None, None).is_ok());
        assert!(stale_emit(Some(1), None).is_ok());
    }

    #[test]
    fn a_take_less_error_never_paints_over_a_live_take() {
        // a failed second start carries no token: its error must not
        // clobber the pill (or its dismissal) of a take that is live
        assert_eq!(stale_emit(None, Some(3)), Err(3));
    }
}
