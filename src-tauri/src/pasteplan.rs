//! The paste plan: the one data description of a single paste, its
//! fixed ordered steps, and the closed verdict set (GLOSSARY: paste plan,
//! paste address, paste verdict; ADR 0003).
//!
//! This module is pure: it decides, it never performs. `paste.rs` is the
//! effects layer that executes a plan's steps; the executor owns the
//! RequestPaste dispatch and the bridge stays a one-line adapter at
//! the seam.

use crate::state::HistoryItem;

/// The closed outcome of one paste plan (GLOSSARY: paste verdict). Each
/// verdict carries its one consequence; an un-Pasted verdict never injects
/// a paste and never promotes an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteVerdict {
    /// The entry was written and injected into the paste address.
    Pasted,
    /// Nothing was selected: the bezel closed without a paste.
    NoSelection,
    /// The clipboard write failed; the inject step never fires.
    WriteFailed,
    /// The entry's backing asset (an image PNG) is gone; the inject step
    /// never fires, so no stale clipboard content is injected.
    MissingAsset,
    /// The write landed but the platform could not inject the paste; the
    /// entry sits on the clipboard ready for a manual paste.
    PasteBackUnavailable,
}

/// The closed ordered step set of a paste plan, executed in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Hide the bezel window first so focus returns to the paste address.
    Hide,
    /// Write the selected entry to the clipboard.
    Write { item: HistoryItem },
    /// Inject the paste into the app that holds focus.
    Inject,
    /// Move the pasted entry to the top of its store.
    Promote { item: HistoryItem },
    /// Exit search mode and reset the query.
    ClearSearch,
}

/// The one plan for a single paste request: decided before any effect
/// fires. Every paste request yields exactly one plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PastePlan {
    steps: Vec<Step>,
}

impl PastePlan {
    /// The plan for the given selection (or the no-selection branch when
    /// `None`): hide, then on a selection write/inject (with the promote
    /// step when `move_to_top` is set), then clear the search — always.
    pub fn plan(selected: Option<HistoryItem>, move_to_top: bool) -> Self {
        let mut steps = vec![Step::Hide];
        if let Some(item) = selected {
            steps.push(Step::Write { item: item.clone() });
            steps.push(Step::Inject);
            if move_to_top {
                steps.push(Step::Promote { item });
            }
        }
        steps.push(Step::ClearSearch);
        Self { steps }
    }

    /// The plan's steps, in execution order.
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The steps after the write step: what the effects layer runs once
    /// the write outcome is known. Empty when the plan has no write step
    /// (the no-selection plan).
    fn steps_after_write(&self) -> Vec<Step> {
        self.steps
            .iter()
            .skip_while(|s| !matches!(s, Step::Write { .. }))
            .skip(1)
            .cloned()
            .collect()
    }

    /// The steps after the inject step (steps_after_write minus the
    /// Inject head). Empty when the plan has no inject step.
    fn steps_after_inject(&self) -> Vec<Step> {
        self.steps_after_write()
            .into_iter()
            .skip_while(|s| !matches!(s, Step::Inject))
            .skip(1)
            .collect()
    }
}

/// The clipboard write's outcome, reported by the effects layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    /// The clipboard received the entry's content.
    Ok,
    /// The clipboard refused the write (plain text, rich flavor, or image
    /// write): the inject step must not fire against unverified content.
    Failed,
    /// The entry's backing asset is missing (image PNG gone from disk, or
    /// undecodable): there is nothing to write.
    MissingAsset,
}

/// The plan's continuation after the clipboard write: the remaining steps
/// and the verdict so far. An `Ok` write is only provisional Pasted — the
/// inject step still owns its own outcome. On any non-`Ok` outcome the
/// remaining plan reduces to the search clear (abort-on-unverified-write,
/// per ADR 0003: never fire Ctrl+V against unverified content).
pub fn after_write(plan: &PastePlan, outcome: WriteOutcome) -> (Vec<Step>, PasteVerdict) {
    match outcome {
        WriteOutcome::Ok => (plan.steps_after_write(), PasteVerdict::Pasted),
        WriteOutcome::Failed => (vec![Step::ClearSearch], PasteVerdict::WriteFailed),
        WriteOutcome::MissingAsset => (vec![Step::ClearSearch], PasteVerdict::MissingAsset),
    }
}

/// The plan's continuation after the inject step: on failure the promote
/// step is dropped ("promote on Pasted only") and only the search clear
/// remains; the promote step never runs for an un-Pasted verdict.
pub fn after_inject(plan: &PastePlan, injected: bool) -> (Vec<Step>, PasteVerdict) {
    match injected {
        true => (plan.steps_after_inject(), PasteVerdict::Pasted),
        false => (vec![Step::ClearSearch], PasteVerdict::PasteBackUnavailable),
    }
}

/// The focus-handoff decision over a probed frontmost pid: the pure core
/// of the macOS paste-address wait. One call per wait cycle; the caller
/// keeps wiring (sleeps, deadline, probes) and delivers on a terminal
/// decision, re-probes on `Probe`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // exercised on macOS at the paste seam; logic is tested on every platform
pub enum HandoffDecision {
    /// The holder settled: the paste address is this pid.
    Address(i32),
    /// The frontmost application is unreadable: the paste goes into
    /// unknown focus.
    Unknown,
    /// The handoff never completed before the deadline (the app is still
    /// frontmost).
    Timeout,
    /// No deliverable address this cycle: probe again.
    Probe,
}

/// Decide one handoff cycle from its observations: `me` is this process,
/// `front` the pid the probe saw at the beat (`None` when unreadable),
/// `settled` the pid the probe saw 400 ms later (`None` when unreadable
/// or when the beat was still us and no settle was taken), `timed_out`
/// whether the wait deadline has passed. A single-beat blip that the
/// mirror target immediately re-asserts keeps waiting; a settled holder
/// names the paste address.
#[allow(dead_code)] // exercised on macOS at the paste seam; logic is tested on every platform
pub fn handoff_decision(
    me: i32,
    front: Option<i32>,
    settled: Option<i32>,
    timed_out: bool,
) -> HandoffDecision {
    match front {
        None => HandoffDecision::Unknown,
        Some(pid) if pid == me => {
            if timed_out {
                HandoffDecision::Timeout
            } else {
                HandoffDecision::Probe
            }
        }
        Some(other) => match settled {
            Some(pid) if pid == me => HandoffDecision::Probe,
            Some(settled_pid) => HandoffDecision::Address(settled_pid),
            // the settle probe is unreadable: the beat winner is the
            // best-known address (the original wait's fallback)
            None => HandoffDecision::Address(other),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_item(s: &str) -> HistoryItem {
        HistoryItem::text(s.to_string())
    }

    #[test]
    fn no_selection_plan_hides_and_clears_search() {
        let plan = PastePlan::plan(None, true);
        assert_eq!(plan.steps(), &[Step::Hide, Step::ClearSearch]);
    }

    #[test]
    fn selection_plan_writes_and_injects() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item.clone()), false);
        assert_eq!(
            plan.steps(),
            &[
                Step::Hide,
                Step::Write { item: item.clone() },
                Step::Inject,
                Step::ClearSearch,
            ]
        );
    }

    #[test]
    fn promote_step_appears_only_when_the_flag_is_set() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item.clone()), true);
        assert_eq!(
            plan.steps(),
            &[
                Step::Hide,
                Step::Write { item: item.clone() },
                Step::Inject,
                Step::Promote { item },
                Step::ClearSearch,
            ]
        );
    }

    #[test]
    fn ok_write_continues_the_plan() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item.clone()), true);
        let (rest, verdict) = after_write(&plan, WriteOutcome::Ok);
        assert_eq!(
            rest,
            vec![Step::Inject, Step::Promote { item }, Step::ClearSearch,]
        );
        assert_eq!(verdict, PasteVerdict::Pasted);
    }

    #[test]
    fn failed_write_aborts_to_clear_search_only() {
        let plan = PastePlan::plan(Some(text_item("hello")), true);
        let (rest, verdict) = after_write(&plan, WriteOutcome::Failed);
        assert_eq!(rest, vec![Step::ClearSearch]);
        assert_eq!(verdict, PasteVerdict::WriteFailed);
    }

    #[test]
    fn missing_asset_write_aborts_to_clear_search_only() {
        let plan = PastePlan::plan(Some(text_item("hello")), true);
        let (rest, verdict) = after_write(&plan, WriteOutcome::MissingAsset);
        assert_eq!(rest, vec![Step::ClearSearch]);
        assert_eq!(verdict, PasteVerdict::MissingAsset);
    }

    #[test]
    fn failed_inject_drops_the_promote_step() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item), true);
        let (rest, verdict) = after_inject(&plan, false);
        assert_eq!(rest, vec![Step::ClearSearch]);
        assert_eq!(verdict, PasteVerdict::PasteBackUnavailable);
    }

    #[test]
    fn ok_inject_keeps_the_promote_step() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item.clone()), true);
        let (rest, verdict) = after_inject(&plan, true);
        assert_eq!(rest, vec![Step::Promote { item }, Step::ClearSearch]);
        assert_eq!(verdict, PasteVerdict::Pasted);
    }

    #[test]
    fn still_frontmost_beats_keep_waiting() {
        for timed_out in [false, true] {
            let d = handoff_decision(100, Some(100), None, timed_out);
            if timed_out {
                assert_eq!(d, HandoffDecision::Timeout);
            } else {
                assert_eq!(d, HandoffDecision::Probe);
            }
        }
    }

    #[test]
    fn unreadable_frontmost_is_unknown() {
        for settled in [Some(7), None] {
            assert_eq!(
                handoff_decision(100, None, settled, false),
                HandoffDecision::Unknown
            );
        }
    }

    #[test]
    fn single_beat_blip_the_mirror_reasserts_keeps_waiting() {
        assert_eq!(
            handoff_decision(100, Some(7), Some(100), false),
            HandoffDecision::Probe
        );
    }

    #[test]
    fn settled_holder_names_the_paste_address() {
        assert_eq!(
            handoff_decision(100, Some(7), Some(7), false),
            HandoffDecision::Address(7)
        );
    }

    #[test]
    fn settle_probe_unreadable_falls_back_to_the_beat_winner() {
        assert_eq!(
            handoff_decision(100, Some(7), None, false),
            HandoffDecision::Address(7)
        );
    }

    #[test]
    fn timeout_only_applies_while_still_frontmost() {
        assert_eq!(
            handoff_decision(100, Some(7), Some(7), true),
            HandoffDecision::Address(7)
        );
    }
}
