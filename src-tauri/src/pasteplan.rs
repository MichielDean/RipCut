//! The paste plan: the one data description of a single paste, its
//! fixed ordered steps, and the closed verdict set (GLOSSARY: paste plan,
//! paste address, paste verdict; ADR 0003).
//!
//! This module is pure: it decides, it never performs. `paste.rs` is the
//! effects layer that executes a plan's steps; the executor owns the
//! RequestPaste dispatch and the bridge stays a one-line adapter at
//! the seam.

use crate::state::HistoryItem;

/// Whether a clipboard write should be concealed from clipboard-history
/// managers. The dictation plan conceals by default (decision #183: keep
/// dictation out of history unless keep-in-history is on); the bezel plan
/// always records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// A recorded write: external clipboard-history managers treat the
    /// content as new clipboard data.
    Recorded,
    /// A concealed write: external history managers skip it (macOS
    /// `org.nspasteboard.ConcealedType`, Windows exclude-from-history
    /// formats).
    Concealed,
}

/// The closed outcome of one paste plan (GLOSSARY: paste verdict). Each
/// verdict carries its one consequence; an un-Pasted verdict never injects
/// a paste and never promotes an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// Write the selected entry to the clipboard. `suppress_capture`
    /// marks the write as self-produced so this app's capture poller
    /// skips it (bezel pastes and concealed dictation writes); unsuppressed
    /// recorded writes are ingested as new clipboard history — exactly
    /// what keep-in-history dictation asks for (decision #183).
    Write {
        item: HistoryItem,
        mode: WriteMode,
        suppress_capture: bool,
    },
    /// Inject the paste into the app that holds focus.
    Inject,
    /// Move the pasted entry to the top of its store.
    Promote,
    /// Hide the dictation surface (the pill window) after delivery: the
    /// dictation plan's hide runs last, whereas the bezel plan hides
    /// first so focus returns to the paste address.
    HideDictation,
    /// Exit search mode and reset the query.
    ClearSearch,
}

/// The one plan for a single paste request: decided before any effect
/// fires. Every paste request yields exactly one plan. The verdict is
/// part of the plan from the start: a plan without a write step *is* the
/// no-selection paste, and every other plan starts provisional-Pasted
/// until the write (and then the inject) report their outcomes.
#[derive(Debug, Clone, PartialEq)]
pub struct PastePlan {
    steps: Vec<Step>,
    verdict: PasteVerdict,
}

impl PastePlan {
    /// The plan for the given selection (or the no-selection branch when
    /// `None`): hide, then on a selection write/inject (with the promote
    /// step when `move_to_top` is set), then clear the search — always.
    pub fn plan(selected: Option<HistoryItem>, move_to_top: bool) -> Self {
        let mut steps = vec![Step::Hide];
        let verdict = if selected.is_some() {
            // provisional until the write and inject steps report
            PasteVerdict::Pasted
        } else {
            PasteVerdict::NoSelection
        };
        if let Some(item) = selected {
            steps.push(Step::Write {
                item: item.clone(),
                mode: WriteMode::Recorded,
                suppress_capture: true,
            });
            steps.push(Step::Inject);
            if move_to_top {
                steps.push(Step::Promote);
            }
        }
        steps.push(Step::ClearSearch);
        Self { steps, verdict }
    }

    /// The dictation plan (decision #183): no hide before the write — the
    /// delivery happens after transcription completes, so the dictation
    /// surface stays visible through the whole transcription by simply
    /// never interrupting focus; the surface's hide step is the plan's
    /// last step, not its first. The write is concealed from clipboard
    /// history managers (and the poller suppressed) by default; the
    /// keep-in-history setting flips both off — a plain recorded write the
    /// poller ingests. There is no bezel selection or promote step — the
    /// last-dictation slot (the dictation store's head) records the take.
    pub fn dictation_plan(text: String, conceal: bool) -> Self {
        let mode = if conceal {
            WriteMode::Concealed
        } else {
            WriteMode::Recorded
        };
        let steps = vec![
            Step::Write {
                item: HistoryItem::text(text),
                mode,
                suppress_capture: conceal,
            },
            Step::Inject,
            Step::HideDictation,
        ];
        Self {
            steps,
            verdict: PasteVerdict::Pasted,
        }
    }

    /// The plan's steps, in execution order.
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }
    /// The plan's outcome so far: no-selection plans carry theirs from
    /// the constructor; every other plan holds its last transition.
    fn verdict(&self) -> PasteVerdict {
        self.verdict
    }

    /// The steps after the write step: what the effects layer runs once
    /// the write outcome is known. Only `after_write` reaches this, on a
    /// plan whose Write head is consumed next; the continuation never
    /// derives from an already-aborted plan.
    fn steps_after_write(&self) -> Vec<Step> {
        self.steps
            .iter()
            .skip_while(|s| !matches!(s, Step::Write { .. }))
            .skip(1)
            .cloned()
            .collect()
    }

    /// The steps after the inject step: what the effects layer runs once
    /// the inject outcome is known. The write step may already have been
    /// consumed by `after_write`, so this skips from the Inject head
    /// only.
    fn steps_after_inject(&self) -> Vec<Step> {
        self.steps
            .iter()
            .skip_while(|s| !matches!(s, Step::Inject))
            .skip(1)
            .cloned()
            .collect()
    }

    /// The plan's own transition after the clipboard write: the remaining
    /// steps continue (an `Ok` write is only provisional Pasted — the
    /// inject step still owns its own outcome) and the verdict records the
    /// outcome. On any non-`Ok` outcome the remaining plan reduces to the
    /// search clear (abort-on-unverified-write, per ADR 0003: never fire
    /// Ctrl+V against unverified content).
    pub fn after_write(&mut self, outcome: WriteOutcome) {
        self.steps = match outcome {
            WriteOutcome::Ok => self.steps_after_write(),
            WriteOutcome::Failed => vec![Step::ClearSearch],
            WriteOutcome::MissingAsset => vec![Step::ClearSearch],
        };
        self.verdict = match outcome {
            WriteOutcome::Ok => PasteVerdict::Pasted,
            WriteOutcome::Failed => PasteVerdict::WriteFailed,
            WriteOutcome::MissingAsset => PasteVerdict::MissingAsset,
        };
    }

    /// The plan's transition after the inject step: on failure the promote
    /// step is dropped ("promote on Pasted only") and only the search clear
    /// remains; the promote step never runs for an un-Pasted verdict.
    pub fn after_inject(&mut self, injected: bool) {
        self.steps = match injected {
            true => self.steps_after_inject(),
            false => vec![Step::ClearSearch],
        };
        self.verdict = match injected {
            true => PasteVerdict::Pasted,
            false => PasteVerdict::PasteBackUnavailable,
        };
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

/// The effects layer's face, called by the plan runner: one method per
/// effect, in the shapes the effects already report. The production
/// adapter (paste.rs) performs the real window/clipboard/store operations;
/// tests record calls through the same interface.
pub trait PlanEffects {
    /// Hides the bezel window; the runner's verdict so far rides along so
    /// the adapter can keep its per-verdict diagnostics.
    fn hide(&mut self, verdict: &PasteVerdict);
    /// Writes the entry to the clipboard; the plan aborts to the search
    /// clear on any unverified write. The mode selects the recorded vs.
    /// concealed write shape (dictation conceals by default).
    fn write(
        &mut self,
        item: &HistoryItem,
        mode: WriteMode,
        suppress_capture: bool,
    ) -> WriteOutcome;
    /// Injects the paste into the app that holds focus.
    fn inject(&mut self) -> bool;
    /// Moves the pasted entry to the top of its store.
    fn promote(&mut self);
    /// Hides the dictation surface (the pill window) after delivery.
    /// A no-op default keeps impls that have no dictation surface
    /// (tests, adapters without the pill yet) honest without churn.
    fn hide_dictation(&mut self) {}
}

/// Executes the plan's steps against the effects layer. The join — the
/// step order, the abort rules, the verdict progression, the search clear
/// running once after the plan — is the plan's own knowledge, not the
/// executor's re-derivation. Returns the plan's final verdict; the caller
/// finishes the paste (verdict reporting, the one emit rule) itself.
pub fn run(plan: PastePlan, effects: &mut impl PlanEffects) -> PasteVerdict {
    let mut plan = plan;
    let mut remaining = plan.steps().to_vec();
    while let Some((step, rest)) = remaining.split_first() {
        remaining = match step {
            Step::Hide => {
                effects.hide(&plan.verdict());
                rest.to_vec()
            }
            Step::Write {
                item,
                mode,
                suppress_capture,
            } => {
                plan.after_write(effects.write(item, *mode, *suppress_capture));
                plan.steps.clone()
            }
            Step::Inject => {
                let injected = effects.inject();
                plan.after_inject(injected);
                plan.steps.clone()
            }
            Step::Promote => {
                effects.promote();
                rest.to_vec()
            }
            Step::HideDictation => {
                effects.hide_dictation();
                rest.to_vec()
            }
            // the search clear and the view emit run once, after the plan
            Step::ClearSearch => rest.to_vec(),
        };
    }
    plan.verdict()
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
                Step::Write {
                    item: item.clone(),
                    mode: WriteMode::Recorded,
                    suppress_capture: true,
                },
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
                Step::Write {
                    item: item.clone(),
                    mode: WriteMode::Recorded,
                    suppress_capture: true,
                },
                Step::Inject,
                Step::Promote,
                Step::ClearSearch,
            ]
        );
    }

    #[test]
    fn ok_write_continues_the_plan() {
        let item = text_item("hello");
        let mut plan = PastePlan::plan(Some(item.clone()), true);
        plan.after_write(WriteOutcome::Ok);
        assert_eq!(
            plan.steps(),
            &[Step::Inject, Step::Promote, Step::ClearSearch,]
        );
        assert_eq!(plan.verdict(), PasteVerdict::Pasted);
    }

    #[test]
    fn failed_write_aborts_to_clear_search_only() {
        let mut plan = PastePlan::plan(Some(text_item("hello")), true);
        plan.after_write(WriteOutcome::Failed);
        assert_eq!(plan.steps(), &[Step::ClearSearch]);
        assert_eq!(plan.verdict(), PasteVerdict::WriteFailed);
    }

    #[test]
    fn missing_asset_write_aborts_to_clear_search_only() {
        let mut plan = PastePlan::plan(Some(text_item("hello")), true);
        plan.after_write(WriteOutcome::MissingAsset);
        assert_eq!(plan.steps(), &[Step::ClearSearch]);
        assert_eq!(plan.verdict(), PasteVerdict::MissingAsset);
    }

    #[test]
    fn failed_inject_drops_the_promote_step() {
        let item = text_item("hello");
        let mut plan = PastePlan::plan(Some(item), true);
        plan.after_write(WriteOutcome::Ok);
        plan.after_inject(false);
        assert_eq!(plan.steps(), &[Step::ClearSearch]);
        assert_eq!(plan.verdict(), PasteVerdict::PasteBackUnavailable);
    }

    #[test]
    fn ok_inject_keeps_the_promote_step() {
        let item = text_item("hello");
        let mut plan = PastePlan::plan(Some(item.clone()), true);
        plan.after_write(WriteOutcome::Ok);
        plan.after_inject(true);
        assert_eq!(plan.steps(), &[Step::Promote, Step::ClearSearch]);
        assert_eq!(plan.verdict(), PasteVerdict::Pasted);
    }

    // ——— the runner: the join, driven by a recording effects object ———

    /// Records every effect call in order; injects and writes through the
    /// configured outcomes.
    struct RecordingEffects {
        calls: Vec<&'static str>,
        hides: Vec<PasteVerdict>,
        write_outcome: WriteOutcome,
        injected: bool,
    }

    impl RecordingEffects {
        fn ok_write() -> Self {
            Self {
                calls: Vec::new(),
                hides: Vec::new(),
                write_outcome: WriteOutcome::Ok,
                injected: true,
            }
        }
    }

    impl PlanEffects for RecordingEffects {
        fn hide(&mut self, verdict: &PasteVerdict) {
            self.calls.push("hide");
            self.hides.push(*verdict);
        }
        fn write(
            &mut self,
            _item: &HistoryItem,
            _mode: WriteMode,
            _suppress_capture: bool,
        ) -> WriteOutcome {
            self.calls.push("write");
            self.write_outcome.clone()
        }
        fn inject(&mut self) -> bool {
            self.calls.push("inject");
            self.injected
        }
        fn hide_dictation(&mut self) {
            self.calls.push("hide-dictation");
        }
        fn promote(&mut self) {
            self.calls.push("promote");
        }
    }

    #[test]
    fn the_runner_drives_the_happy_path_in_plan_order() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item), true);
        let mut effects = RecordingEffects::ok_write();
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::Pasted);
        assert_eq!(effects.calls, vec!["hide", "write", "inject", "promote"]);
        assert_eq!(
            effects.hides,
            vec![PasteVerdict::Pasted],
            "the hide rides the provisional verdict"
        );
    }

    #[test]
    fn a_failed_write_aborts_the_plan_without_injecting() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item), true);
        let mut effects = RecordingEffects::ok_write();
        effects.write_outcome = WriteOutcome::Failed;
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::WriteFailed);
        // the inject never fires against unverified content (ADR 0003),
        // and the abort's clear consumes the plan's own tail
        assert_eq!(effects.calls, vec!["hide", "write"]);
    }

    #[test]
    fn a_missing_asset_aborts_without_injecting() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item), true);
        let mut effects = RecordingEffects::ok_write();
        effects.write_outcome = WriteOutcome::MissingAsset;
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::MissingAsset);
        assert_eq!(effects.calls, vec!["hide", "write"]);
    }

    #[test]
    fn a_failed_inject_drops_the_promote() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item), true);
        let mut effects = RecordingEffects::ok_write();
        effects.injected = false;
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::PasteBackUnavailable);
        assert_eq!(
            effects.calls,
            vec!["hide", "write", "inject"],
            "promote dropped"
        );
    }

    // Without the move-to-top flag the plan has no promote step at all:
    // the join drives hide, write, inject and stops.
    #[test]
    fn the_promote_less_plan_never_promotes() {
        let item = text_item("hello");
        let plan = PastePlan::plan(Some(item), false);
        let mut effects = RecordingEffects::ok_write();
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::Pasted);
        assert_eq!(effects.calls, vec!["hide", "write", "inject"]);
    }

    #[test]
    fn the_no_selection_plan_hides_only_and_returns_its_verdict() {
        let plan = PastePlan::plan(None, true);
        let mut effects = RecordingEffects::ok_write();
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::NoSelection);
        assert_eq!(effects.calls, vec!["hide"]);
        assert_eq!(
            effects.hides,
            vec![PasteVerdict::NoSelection],
            "the hide rider distinguishes the no-selection branch"
        );
    }

    // ——— the dictation plan (decision #183): delivery, not bezel paste ———

    #[test]
    fn the_dictation_plan_hides_after_not_before() {
        let plan = PastePlan::dictation_plan("typed".into(), true);
        assert_eq!(
            plan.steps(),
            &[
                Step::Write {
                    item: HistoryItem::text("typed".into()),
                    mode: WriteMode::Concealed,
                    suppress_capture: true,
                },
                Step::Inject,
                Step::HideDictation,
            ],
            "no leading hide: the dictation surface never interrupts focus; \
             its hide is the delivery's last step"
        );
    }

    #[test]
    fn the_dictation_plan_runs_write_inject_then_hides_the_surface() {
        let plan = PastePlan::dictation_plan("typed".into(), true);
        let mut effects = RecordingEffects::ok_write();
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::Pasted);
        assert_eq!(
            effects.calls,
            vec!["write", "inject", "hide-dictation"],
            "the surface stays visible through the write and inject"
        );
    }

    #[test]
    fn keep_in_history_flips_both_the_concealment_and_the_poller_suppression_off() {
        let plan = PastePlan::dictation_plan("typed".into(), false);
        assert_eq!(
            plan.steps(),
            &[
                Step::Write {
                    item: HistoryItem::text("typed".into()),
                    mode: WriteMode::Recorded,
                    suppress_capture: false,
                },
                Step::Inject,
                Step::HideDictation,
            ]
        );
    }

    #[test]
    fn a_failed_dictation_write_never_injects_and_never_hides() {
        let plan = PastePlan::dictation_plan("typed".into(), true);
        let mut effects = RecordingEffects::ok_write();
        effects.write_outcome = WriteOutcome::Failed;
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::WriteFailed);
        assert_eq!(
            effects.calls,
            vec!["write"],
            "the inject never fires against unverified content; the surface stays up"
        );
    }

    #[test]
    fn a_failed_dictation_inject_keeps_the_abort_shape() {
        let plan = PastePlan::dictation_plan("typed".into(), true);
        let mut effects = RecordingEffects::ok_write();
        effects.injected = false;
        let verdict = run(plan, &mut effects);
        assert_eq!(verdict, PasteVerdict::PasteBackUnavailable);
        assert_eq!(effects.calls, vec!["write", "inject"]);
    }

    #[test]
    fn the_verdict_is_baked_into_the_constructor() {
        assert_eq!(
            PastePlan::plan(None, true).verdict(),
            PasteVerdict::NoSelection
        );
        assert_eq!(
            PastePlan::plan(Some(text_item("hello")), false).verdict(),
            PasteVerdict::Pasted,
            "provisional until the steps report"
        );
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
