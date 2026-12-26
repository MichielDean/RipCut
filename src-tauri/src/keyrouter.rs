//! Key router: the single dispatcher every key event and role trigger
//! crosses. Pure core — consumes inputs, emits actions — with one thin
//! executor in `lib.rs` performing them against Tauri/AppState.
//!
//! Single-dispatch rule (ADR 0001): a key crosses exactly one dispatcher.
//! The Windows skip-when-visible policy for shortcut-sourced roles lives
//! here as one constructor knob, not as cfg guards at each dispatch site.

/// The fixed set of hotkey actions (see GLOSSARY.md: Role).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Main chord: open the bezel, or cycle back while it is open.
    Main,
    /// Walk one entry back while the bezel is visible.
    Prev,
    /// Walk one entry forward while the bezel is visible.
    Next,
    /// Dictation chord: hold-to-talk or tap-toggle (settings), a global
    /// grab on every platform — there is no bezel beneath it to redispatch
    /// keys while the flow runs.
    Dictate,
    /// Resend-last-dictation chord (#198): re-pastes the dictation store's
    /// head through the fresh take's delivery path, no capture. The
    /// description may be empty — empty means disabled, and the role
    /// registers nothing (see settings::role_shortcut).
    Resend,
}

impl Role {
    /// Wayland portal trigger names in declared order.
    pub const ALL: [Role; 5] = [
        Role::Main,
        Role::Prev,
        Role::Next,
        Role::Dictate,
        Role::Resend,
    ];

    pub fn parse(name: &str) -> Option<Role> {
        match name {
            "main" => Some(Role::Main),
            "prev" => Some(Role::Prev),
            "next" => Some(Role::Next),
            "dictate" => Some(Role::Dictate),
            "resend" => Some(Role::Resend),
            _ => None,
        }
    }

    /// Whether this role holds an OS-level global registration. On Windows
    /// the daemon LL-hook stream dispatches every key: while the bezel is
    /// closed the walk roles act on nothing, so a global grab would only
    /// steal Ctrl+Shift+Arrow from other apps — the open state is fully
    /// covered by the stream (Keyrouter ADR 0001: one key, one dispatcher).
    /// The dictate role still registers on Windows: the chord must fire
    /// with no bezel beneath it, exactly like Main.
    pub fn os_registered(self) -> bool {
        !cfg!(target_os = "windows") || !matches!(self, Role::Prev | Role::Next)
    }

    /// The portal trigger id for this role.
    pub fn portal_name(self) -> &'static str {
        match self {
            Role::Main => "main",
            Role::Prev => "prev",
            Role::Next => "next",
            Role::Dictate => "dictate",
            Role::Resend => "resend",
        }
    }
}

/// How the dictation chord's press and release nest — the donor (freeflow)
/// hold/toggle latch. The mode is a settings fact, snapshotted per
/// dispatch like the other facts, never core state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DictateMode {
    /// Press starts, release stops and transcribes.
    Hold,
    /// Each press flips the state; releases decide nothing.
    Toggle,
}

impl DictateMode {
    pub fn parse(name: &str) -> Option<DictateMode> {
        match name.trim().to_ascii_lowercase().as_str() {
            "hold" => Some(DictateMode::Hold),
            "toggle" => Some(DictateMode::Toggle),
            _ => None,
        }
    }
}

/// Platform-neutral key identity (see GLOSSARY.md: key router input).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Esc,
    Tab,
    Return,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Letter(char),
    Digit(u32),
    Modifier(Modifier),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modifier {
    Shift,
    Ctrl,
    Other,
}

/// One key event as the router sees it. Every fact arrives with the
/// event: `bezel_visible`, `searching`, `chord_uses_ctrl` and
/// `cancel_is_space` are adapter-supplied facts read at delivery time —
/// the router gates on the real window state and the settings the
/// adapter snapshots, never on a stale flag held inside the core.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyInput {
    pub code: Key,
    pub is_press: bool,
    pub bezel_visible: bool,
    pub searching: bool,
    /// Whether the configured chord is ctrl-flavoured. A run-time settings
    /// fact: the dispatch adapter snapshots it per key stream event; the
    /// webview path reads the same snapshot too, where it is inert — the
    /// webview never delivers a ctrl keyup, so the fact is never consulted.
    pub chord_uses_ctrl: bool,
    /// Whether the configured cancel gesture is the space bar
    /// (Windows default; otherwise Escape cancels and space only aborts
    /// the chord). Snapshot with each dispatch like the other facts.
    pub cancel_is_space: bool,
    /// Whether a dictation take is live right now (adapter fact from
    /// DictationState). While true, the cancel gesture discards the take
    /// globally — including while the bezel is hidden, where key events
    /// otherwise do nothing.
    pub dictating: bool,
}

/// What a platform shortcut source does to roles while the bezel is
/// visible. Windows runs the daemon stream as the sole key dispatcher
/// while the bezel is open, so the plugin shortcut handler must yield
/// (SkipWhenVisible); Linux X11 with the RECORD stream runs the same
/// model and yields for the same reason. macOS and the stream-less
/// sessions (Wayland portal, X11 without RECORD) keep Always: the
/// chord-hold walk is carried by the registered shortcuts there, and
/// plain bezel keys cross the focused webview.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShortcutPolicy {
    Always,
    SkipWhenVisible,
}

/// What the executor should do. Emitted by the router; performed elsewhere.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Show the bezel (main chord while hidden).
    OpenBezel,
    /// Main chord while visible: step back + emit the step event.
    Cycle,
    HideBezel,
    /// Fire the paste bridge exactly once.
    RequestPaste,
    ToggleSearch,
    ClearSearch,
    PushSearch(char),
    PopSearch,
    StepBack,
    StepForward,
    Jump(usize),
    Favorite,
    /// `s` in the bezel: save the selected entry to disk.
    Save {
        with_shift: bool,
    },
    ToggleStore,
    /// Delete/Backspace in the bezel: delete the selected item from the
    /// active store only.
    DeleteSelected,
    /// Dictation chord press (hold start, or toggle flip).
    DictateStart,
    /// Dictation chord release (hold) or flip (toggle): stop and transcribe.
    DictateStop,
    /// The cancel gesture during a live take: discard the audio silently.
    DictateCancel,
    /// The resend chord: re-paste the dictation store's head (#198).
    /// Stateless — the delivery reads the store at execution time, so the
    /// core holds no resend arm.
    ResendLast,
}

/// The executor's emit rule asks this instead of restating the list, so a
/// new view-mutating action is born with its publish behaviour (the
/// router's "touch once" rule from ADR 0001).
impl Action {
    pub fn mutates_view(&self) -> bool {
        matches!(
            self,
            Action::Cycle
                | Action::ToggleSearch
                | Action::ClearSearch
                | Action::PushSearch(_)
                | Action::PopSearch
                | Action::StepBack
                | Action::StepForward
                | Action::Jump(_)
                | Action::Favorite
                | Action::Save { .. }
                | Action::ToggleStore
                | Action::DeleteSelected
        )
    }
}

/// The pure core. Owns chord-modifier tracking and the paste-arm (the
/// exactly-one-paste invariant); everything else — window state, run-time
/// settings facts — is an input fact or an emitted action.
pub struct Core {
    shift_held: bool,
    ctrl_held: bool,
    armed: bool,
    /// Whether the dictation chord owns the live take (the donor latch):
    /// only a take this key started ends on this key's release.
    dictate_live: bool,
    policy: ShortcutPolicy,
}

impl Core {
    pub fn new(policy: ShortcutPolicy) -> Core {
        Core {
            shift_held: false,
            ctrl_held: false,
            armed: false,
            dictate_live: false,
            policy,
        }
    }

    /// Whether this key's press is the bound cancel gesture: the gesture
    /// binding is an input fact (KeyInput::cancel_is_space), not core
    /// state, so a rebinding is observed by the very next dispatch.
    fn press_is_cancel(ev: &KeyInput) -> bool {
        match ev.code {
            Key::Esc => !ev.cancel_is_space,
            Key::Space => ev.cancel_is_space,
            _ => false,
        }
    }

    /// Whether a press discards a live dictation take: Esc discards on
    /// every platform (#196 acceptance), plus whatever the bound cancel
    /// gesture is — on Windows that is space, whose Esc stays owned by
    /// Ctrl+Shift+Esc when the bezel is visible.
    fn take_cancel_gesture(ev: &KeyInput) -> bool {
        matches!(ev.code, Key::Esc) || Self::press_is_cancel(ev)
    }

    /// Appends the take cancel to a bezel-cancel action list.
    fn push_cancel(&self, take_cancel: bool, acts: Vec<Action>) -> Vec<Action> {
        if take_cancel {
            let mut acts = acts;
            acts.push(Action::DictateCancel);
            acts
        } else {
            acts
        }
    }

    /// A role trigger from a shortcut or the Wayland portal.
    pub fn role(&mut self, role: Role, bezel_visible: bool) -> Vec<Action> {
        if bezel_visible && self.policy == ShortcutPolicy::SkipWhenVisible {
            // Single dispatch: the key stream already owns keys while the
            // bezel is visible.
            return Vec::new();
        }
        match (role, bezel_visible) {
            (Role::Prev, true) => vec![Action::StepBack],
            (Role::Next, true) => vec![Action::StepForward],
            (Role::Main, true) => vec![Action::Cycle],
            (Role::Main, false) => {
                self.armed = true;
                vec![Action::OpenBezel]
            }
            (Role::Resend, _) => vec![Action::ResendLast],
            // Walk roles while the bezel is closed do nothing.
            _ => Vec::new(),
        }
    }

    /// The dictation chord dispatch (press and release, shortcut or
    /// portal). The mode is a settings fact; the latch means a hold
    /// release only stops a take this key started, so a take begun
    /// elsewhere (dev trigger, later the pill button) ends through its
    /// own affordance, never by an unrelated key release.
    pub fn dictate(&mut self, is_press: bool, mode: DictateMode) -> Vec<Action> {
        match (mode, is_press) {
            (DictateMode::Hold, true) => {
                if self.dictate_live {
                    Vec::new()
                } else {
                    self.dictate_live = true;
                    vec![Action::DictateStart]
                }
            }
            (DictateMode::Hold, false) => {
                if self.dictate_live {
                    self.dictate_live = false;
                    vec![Action::DictateStop]
                } else {
                    Vec::new()
                }
            }
            (DictateMode::Toggle, true) => {
                self.dictate_live = !self.dictate_live;
                if self.dictate_live {
                    vec![Action::DictateStart]
                } else {
                    vec![Action::DictateStop]
                }
            }
            (DictateMode::Toggle, false) => Vec::new(),
        }
    }

    /// The resend chord dispatch (#198): a press-only role with no core
    /// state — the slot read and the paste happen in the executor, and no
    /// arm/latch needs clearing. The `dictating` fact (snapshot at
    /// dispatch, like every other run-time fact) holds the gesture floor:
    /// while a take is live the resend press is consumed and delivers
    /// nothing — the take owns the focus handoff the delivery would
    /// interrupt.
    pub fn resend(&mut self, dictating: bool) -> Vec<Action> {
        if dictating {
            return Vec::new();
        }
        vec![Action::ResendLast]
    }

    /// A key event from the daemon/hook stream.
    pub fn key(&mut self, ev: KeyInput) -> Vec<Action> {
        // Modifier tracking happens before the visibility gate, matching
        // today's worker: chords are observed even while the bezel is open.
        match ev.code {
            Key::Modifier(Modifier::Shift) => {
                self.shift_held = ev.is_press;
            }
            Key::Modifier(Modifier::Ctrl) if ev.is_press => self.ctrl_held = true,
            Key::Modifier(Modifier::Ctrl) if !ev.is_press => {
                // Ctrl keyup falls through as the chord release, but only
                // when the configured chord actually uses ctrl — an input
                // fact, so a settings change that lands before a dispatch is
                // already in effect. Ctrl release deliberately leaves
                // ctrl_held set, as today.
                let chord = ev.chord_uses_ctrl;
                if chord && self.armed {
                    self.armed = false;
                    if self.dictate_live {
                        // A live dictation take holds the gesture floor:
                        // the chord release pastes nothing while the mic
                        // feed records — the two flows never interleave a
                        // paste into a take.
                        return Vec::new();
                    }
                    return vec![Action::RequestPaste];
                }
                return Vec::new();
            }
            Key::Modifier(_) => return Vec::new(),
            _ => {}
        }

        if !ev.is_press {
            return Vec::new();
        }
        // The cancel gesture discards a live take globally (decision #185):
        // Esc always, plus the bound cancel key — ahead of the visibility
        // gate, since dictation runs with the bezel hidden. The latch
        // clears with the take, so a later hold release stops nothing.
        let take_cancel = ev.dictating && Self::take_cancel_gesture(&ev);
        if take_cancel {
            self.dictate_live = false;
            if !ev.bezel_visible {
                return vec![Action::DictateCancel];
            }
            // Bezel visible: the cancel branch below fires too; the take
            // cancel rides along with the bezel's own cancellation.
        }
        if !ev.bezel_visible {
            return Vec::new();
        }
        let shift = self.shift_held;
        match ev.code {
            Key::Esc => {
                if ev.searching {
                    // Esc exits search first, leaves the bezel open; a
                    // live take still discards (the take cancel is global).
                    self.push_cancel(take_cancel, vec![Action::ClearSearch])
                } else if Self::press_is_cancel(&ev) {
                    // Cancelling: hide the bezel and consume the pending
                    // paste, so releasing the chord afterwards pastes
                    // nothing.
                    self.armed = false;
                    self.push_cancel(take_cancel, vec![Action::HideBezel])
                } else if take_cancel {
                    // Esc is not the bound cancel key, but during a live
                    // take it discards on every platform (#196 acceptance).
                    vec![Action::DictateCancel]
                } else {
                    // Space is the bound cancel key: Esc passes through to
                    // the system (Ctrl+Shift+Esc belongs to Task Manager).
                    Vec::new()
                }
            }
            Key::Tab => {
                // Searching is sticky: releasing the chord must not paste
                // (that is Tab's whole purpose).
                self.armed = false;
                vec![Action::ToggleSearch]
            }
            Key::Return => {
                self.armed = false;
                vec![Action::RequestPaste, Action::HideBezel]
            }
            // The walk mapping: Right/Down goes backward (older), Left/Up
            // goes forward (newer).
            Key::Right => vec![Action::StepBack],
            Key::Down => vec![Action::StepBack],
            Key::Left => vec![Action::StepForward],
            Key::Up => vec![Action::StepForward],
            Key::Backspace => {
                if ev.searching {
                    vec![Action::PopSearch]
                } else {
                    // Bezel-manager parity: backspace outside search deletes the
                    // selected entry.
                    vec![Action::DeleteSelected]
                }
            }
            Key::Delete => vec![Action::DeleteSelected],
            Key::Space => {
                if self.ctrl_held && self.shift_held {
                    // Chord abort: Ctrl+Shift+Space closes the bezel.
                    self.armed = false;
                    self.push_cancel(take_cancel, vec![Action::HideBezel])
                } else if ev.searching {
                    // Search typing owns plain space under either binding;
                    // the take cancel remains global (rides along here).
                    self.push_cancel(take_cancel, vec![Action::PushSearch(' ')])
                } else if Self::press_is_cancel(&ev) {
                    // The bound cancel key: when space is bound, the plain
                    // space key cancels the bezel (Esc would be eaten by
                    // the OS's Ctrl+Shift+Esc, so space is the gesture).
                    self.armed = false;
                    self.push_cancel(take_cancel, vec![Action::HideBezel])
                } else {
                    // Unbound space (Esc is the cancel key) decides nothing
                    // outside search; a live take keeps it that way — its
                    // Esc-based discard is the global path.
                    Vec::new()
                }
            }
            Key::Letter(letter) => {
                if ev.searching {
                    vec![Action::PushSearch(letter)]
                } else if letter == 'f' {
                    if shift {
                        vec![Action::Favorite]
                    } else {
                        vec![Action::ToggleStore]
                    }
                } else if letter == 's' {
                    vec![Action::Save { with_shift: shift }]
                } else {
                    Vec::new()
                }
            }
            Key::Digit(d) => {
                if ev.searching {
                    let c = char::from_digit(d, 10).unwrap_or('0');
                    vec![Action::PushSearch(c)]
                } else {
                    // Digits map to the bezel counter's 1-based positions:
                    // 1 selects the newest entry, 9 the ninth. 0 has no
                    // position, so it is ignored.
                    if d == 0 {
                        Vec::new()
                    } else {
                        vec![Action::Jump(d as usize - 1)]
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    /// The bezel was closed through another path (e.g. an item was pasted by
    /// the bridge); disarm so a later chord release does not double-paste.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(test)]
mod tests {
    use super::Action as A;
    use super::{Core, Key, KeyInput, Modifier, Role, ShortcutPolicy};

    fn press(code: Key, visible: bool, searching: bool) -> KeyInput {
        KeyInput {
            code,
            is_press: true,
            bezel_visible: visible,
            searching,
            chord_uses_ctrl: true,
            cancel_is_space: false,
            dictating: false,
        }
    }

    fn release(code: Key, visible: bool) -> KeyInput {
        KeyInput {
            code,
            is_press: false,
            bezel_visible: visible,
            searching: false,
            chord_uses_ctrl: true,
            cancel_is_space: false,
            dictating: false,
        }
    }

    fn cancel_binds_space(mut input: KeyInput) -> KeyInput {
        input.cancel_is_space = true;
        input
    }

    fn ctrl_up(visible: bool) -> KeyInput {
        release(Key::Modifier(super::Modifier::Ctrl), visible)
    }

    fn core() -> Core {
        Core::new(ShortcutPolicy::Always)
    }

    fn dictating(mut input: KeyInput) -> KeyInput {
        input.dictating = true;
        input
    }

    fn press_esc_dictating(visible: bool) -> KeyInput {
        dictating(press(Key::Esc, visible, false))
    }

    fn press_space_dictating(visible: bool) -> KeyInput {
        dictating(cancel_binds_space(press(Key::Space, visible, false)))
    }

    // ——— dictation chord (the donor hold/toggle latch) ———

    #[test]
    fn hold_press_starts_release_stops_once() {
        let mut c = core();
        assert_eq!(
            c.dictate(true, super::DictateMode::Hold),
            vec![A::DictateStart]
        );
        assert_eq!(
            c.dictate(false, super::DictateMode::Hold),
            vec![A::DictateStop]
        );
        // The latch consumed the take: a second release stops nothing.
        assert!(c.dictate(false, super::DictateMode::Hold).is_empty());
    }

    #[test]
    fn hold_release_does_not_stop_a_take_it_did_not_start() {
        let mut c = core();
        // The take started elsewhere (dev trigger): the hold release must
        // not end someone else's take.
        assert!(c.dictate(false, super::DictateMode::Hold).is_empty());
    }

    #[test]
    fn toggle_presses_flip_and_releases_decide_nothing() {
        let mut c = core();
        assert_eq!(
            c.dictate(true, super::DictateMode::Toggle),
            vec![A::DictateStart]
        );
        assert_eq!(
            c.dictate(false, super::DictateMode::Toggle),
            Vec::<A>::new()
        );
        assert_eq!(
            c.dictate(true, super::DictateMode::Toggle),
            vec![A::DictateStop]
        );
        // Another press starts again.
        assert_eq!(
            c.dictate(true, super::DictateMode::Toggle),
            vec![A::DictateStart]
        );
        // Cancel-equivalent state resets the flip for the next press.
        c.key(press_esc_dictating(false));
        assert_eq!(
            c.dictate(true, super::DictateMode::Toggle),
            vec![A::DictateStart]
        );
    }

    #[test]
    fn esc_discards_a_live_take_while_the_bezel_is_hidden() {
        let mut c = core();
        c.dictate(true, super::DictateMode::Hold);
        // The daemon stream sees Esc globally (bezel hidden, key presses
        // otherwise inert): the take must discard.
        assert_eq!(c.key(press_esc_dictating(false)), vec![A::DictateCancel]);
        // The latch cleared: the hold release stops nothing.
        assert!(c.dictate(false, super::DictateMode::Hold).is_empty());
    }

    #[test]
    fn bound_space_discards_a_live_take_on_windows_shape() {
        let mut c = core();
        c.dictate(true, super::DictateMode::Hold);
        assert_eq!(c.key(press_space_dictating(false)), vec![A::DictateCancel]);
        assert!(c.dictate(false, super::DictateMode::Hold).is_empty());
    }

    #[test]
    fn esc_discards_even_when_space_is_the_cancel_key() {
        // Windows: Esc belongs to Ctrl+Shift+Esc while the bezel is open,
        // but during a live take Esc discards on every platform (#196).
        let mut c = core();
        c.dictate(true, super::DictateMode::Toggle);
        assert_eq!(
            c.key(cancel_binds_space(press_esc_dictating(false))),
            vec![A::DictateCancel]
        );
        assert!(c.dictate(false, super::DictateMode::Toggle).is_empty());
    }

    #[test]
    fn esc_discards_and_cancels_when_both_flows_are_live() {
        // The clipboard arm and a dictation take can both be live (chord
        // held, then the dictate chord). One Esc cancels both, and the
        // chord release afterwards pastes nothing — neither flow misfires.
        let mut c = core();
        c.role(Role::Main, false); // armed + bezel open
        c.dictate(true, super::DictateMode::Toggle); // take live
        assert_eq!(
            c.key(press_esc_dictating(true)),
            vec![A::HideBezel, A::DictateCancel]
        );
        assert!(c.key(ctrl_up(true)).is_empty());
    }

    #[test]
    fn esc_keeps_bezel_meaning_while_searching_and_still_discards() {
        let mut c = core();
        c.dictate(true, super::DictateMode::Toggle);
        c.key(press(Key::Tab, true, false));
        assert_eq!(
            c.key(dictating(press(Key::Esc, true, true))),
            vec![A::ClearSearch, A::DictateCancel]
        );
    }

    #[test]
    fn bind_space_types_into_search_even_while_dictating() {
        let mut c = core();
        c.dictate(true, super::DictateMode::Toggle);
        c.key(press(Key::Tab, true, false));
        // Space-bound cancel, searching: space keeps typing its char and
        // the take cancel rides along.
        let search_space = dictating(cancel_binds_space(press(Key::Space, true, true)));
        assert_eq!(
            c.key(search_space),
            vec![A::PushSearch(' '), A::DictateCancel]
        );
    }

    #[test]
    fn space_under_the_escape_binding_neither_cancels_bezel_nor_take() {
        // Esc-bound cancel (mac/linux default): plain space during a live
        // take, bezel open, no chord held — space decides nothing here
        // (Esc is the global discard path), and it must not cancel the
        // bezel either.
        let mut c = core();
        c.role(Role::Main, false); // armed + bezel open
        c.dictate(true, super::DictateMode::Toggle);
        assert!(c.key(dictating(press(Key::Space, true, false))).is_empty());
        // The take is still live and the chord release still suppressed.
        assert!(c.key(ctrl_up(true)).is_empty());
        // Esc still discards the take and cancels the bezel.
        assert_eq!(
            c.key(press_esc_dictating(true)),
            vec![A::HideBezel, A::DictateCancel]
        );
    }

    #[test]
    fn mode_changed_mid_take_routes_through_the_latch() {
        // A take started in hold mode, then the user flips the setting to
        // toggle: the next press reads the new mode and its flip ends the
        // take (DictateStop), after which a release is a no-op.
        let mut c = core();
        assert_eq!(
            c.dictate(true, super::DictateMode::Hold),
            vec![A::DictateStart]
        );
        assert_eq!(
            c.dictate(true, super::DictateMode::Toggle),
            vec![A::DictateStop]
        );
        // The flip-off consumed the latch: the hold-mode release of the
        // old chord ends nothing.
        assert!(c.dictate(false, super::DictateMode::Hold).is_empty());
    }

    #[test]
    fn esc_without_a_take_does_not_start_canceling() {
        // The dictating flag is the recording fact: without it, Esc keeps
        // its exact pre-dictation semantics.
        let mut c = core();
        c.role(Role::Main, false);
        assert_eq!(c.key(press(Key::Esc, true, false)), vec![A::HideBezel]);
        let mut c2 = core();
        assert!(c2.key(press(Key::Esc, false, false)).is_empty());
    }

    #[test]
    fn chord_release_while_dictating_pastes_nothing() {
        // A live take holds the gesture floor: a chord release during it
        // neither pastes nor leaves the arm dangling.
        let mut c = core();
        c.role(Role::Main, false);
        c.dictate(true, super::DictateMode::Toggle);
        assert!(c.key(ctrl_up(false)).is_empty());
        // After the take ends (the toggle-off press), the next chord
        // arms and pastes normally.
        c.dictate(true, super::DictateMode::Toggle);
        c.role(Role::Main, false);
        assert_eq!(c.key(ctrl_up(false)), vec![A::RequestPaste]);
    }

    // ——— dictation registration policy ———

    #[test]
    fn dictate_and_resend_are_os_registered_on_every_platform() {
        // The chord must fire with no bezel beneath it, exactly like Main:
        // on Windows the daemon stream covers walk keys while closed, and
        // the dictation chord is a grab like Main's. The resend chord is
        // the same grab shape (#198).
        assert_eq!(Role::ALL.len(), 5);
        for role in Role::ALL {
            if matches!(role, Role::Dictate | Role::Resend) {
                assert!(role.os_registered());
            }
        }
        assert!(Role::parse("resend").is_some());
        assert_eq!(Role::Resend.portal_name(), "resend");
    }

    #[test]
    fn resend_press_repeats_once_per_press_with_no_state() {
        // No arm or latch: each press is one delivery, hidden or visible.
        let mut c = core();
        assert_eq!(c.resend(false), vec![A::ResendLast]);
        assert_eq!(c.resend(false), vec![A::ResendLast]);
        // No state leaked into the clipboard arm.
        assert!(c.key(ctrl_up(false)).is_empty());
    }

    #[test]
    fn a_live_take_holds_the_resend_press() {
        // The gesture floor: with a take live the resend press is
        // consumed (no delivery racing the take's own focus handoff), and
        // the same press delivers once the floor releases.
        let mut c = core();
        c.dictate(true, super::DictateMode::Hold);
        assert!(c.resend(true).is_empty());
        // the take ends; the floor releases with the latch
        assert_eq!(
            c.dictate(false, super::DictateMode::Hold),
            vec![A::DictateStop]
        );
        assert_eq!(c.resend(false), vec![A::ResendLast]);
    }

    #[test]
    fn resend_windows_policy_skips_while_visible_like_other_role_triggers() {
        let mut c = Core::new(ShortcutPolicy::SkipWhenVisible);
        assert!(c.role(Role::Resend, true).is_empty());
        assert_eq!(c.role(Role::Resend, false), vec![A::ResendLast]);
    }

    #[test]
    fn role_main_hidden_opens_and_arms() {
        let mut c = core();
        assert_eq!(c.role(Role::Main, false), vec![A::OpenBezel]);
    }

    #[test]
    fn role_main_visible_cycles() {
        let mut c = core();
        assert_eq!(c.role(Role::Main, true), vec![A::Cycle]);
    }

    #[test]
    fn prev_next_only_act_while_visible() {
        let mut c = core();
        assert_eq!(c.role(Role::Prev, true), vec![A::StepBack]);
        assert_eq!(c.role(Role::Next, true), vec![A::StepForward]);
        assert!(c.role(Role::Prev, false).is_empty());
        assert!(c.role(Role::Next, false).is_empty());
    }

    #[test]
    fn exactly_one_paste_per_arm() {
        let mut c = core();
        c.role(Role::Main, false);
        assert_eq!(c.key(ctrl_up(false)), vec![A::RequestPaste]);
        assert!(c.key(ctrl_up(false)).is_empty());
    }

    #[test]
    fn tab_makes_searching_sticky() {
        let mut c = core();
        c.role(Role::Main, false);
        assert_eq!(c.key(press(Key::Tab, true, false)), vec![A::ToggleSearch]);
        assert!(c.key(ctrl_up(true)).is_empty());
    }

    #[test]
    fn esc_bezel_cancels_the_pending_paste() {
        // Chord opens the bezel and arms a paste. Esc while the chord is
        // still held (the user's "cancel" gesture) hides the bezel and
        // MUST disarm: releasing the modifiers afterwards pastes nothing.
        let mut c = core();
        c.role(Role::Main, false);
        assert_eq!(c.key(press(Key::Esc, true, false)), vec![A::HideBezel]);
        assert!(c.key(ctrl_up(false)).is_empty());
    }

    #[test]
    fn bound_space_cancels_with_or_without_the_chord() {
        // Windows default: the cancel key is the space bar. Plain space
        // (no chord held) cancels the bezel and disarms the pending paste.
        let mut c = core();
        c.role(Role::Main, false);
        assert_eq!(
            c.key(cancel_binds_space(press(Key::Space, true, false))),
            vec![A::HideBezel]
        );
        assert!(c.key(ctrl_up(false)).is_empty());
        // Esc is then inert in browse view: the OS owns Ctrl+Shift+Esc.
        c.role(Role::Main, false);
        assert!(
            c.key(cancel_binds_space(press(Key::Esc, true, false)))
                .is_empty()
        );
        // Chord-held space cancels too (the pre-existing chord abort).
        c.role(Role::Main, false);
        c.key(press(Key::Modifier(Modifier::Shift), true, false));
        c.key(press(Key::Modifier(Modifier::Ctrl), true, false));
        assert_eq!(
            c.key(cancel_binds_space(press(Key::Space, true, false))),
            vec![A::HideBezel]
        );
        assert!(c.key(ctrl_up(false)).is_empty());
    }

    #[test]
    fn cancel_binding_is_an_input_fact() {
        // The same space press binds to different gestures depending on
        // what the dispatch snapshot read: the fact rides the input, so a
        // settings change is in effect for the very next event.
        let mut c = core();
        c.role(Role::Main, false);
        assert_eq!(
            c.key(cancel_binds_space(press(Key::Space, true, false))),
            vec![A::HideBezel]
        );
        assert!(c.key(ctrl_up(false)).is_empty());
    }

    #[test]
    fn bound_space_still_types_spaces_in_search() {
        let mut c = core();
        c.role(Role::Main, false);
        c.key(press(Key::Tab, true, false));
        assert_eq!(
            c.key(cancel_binds_space(press(Key::Space, true, true))),
            vec![A::PushSearch(' ')]
        );
    }

    #[test]
    fn space_aborts_the_chord_under_the_escape_binding() {
        // While Escape is the cancel key, chord-held space keeps its
        // existing abort, but plain space does nothing outside search.
        let mut c = core();
        c.role(Role::Main, false);
        c.key(press(Key::Modifier(Modifier::Shift), true, false));
        c.key(press(Key::Modifier(Modifier::Ctrl), true, false));
        assert_eq!(c.key(press(Key::Space, true, false)), vec![A::HideBezel]);
        // Plain space (no chord, not searching) does nothing.
        c.key(release(Key::Modifier(Modifier::Shift), false));
        c.key(release(Key::Modifier(Modifier::Ctrl), false));
        c.role(Role::Main, false);
        assert!(c.key(press(Key::Space, true, false)).is_empty());
    }

    #[test]
    fn esc_exits_search_first() {
        let mut c = core();
        c.role(Role::Main, false);
        // Searching Esc only clears the query; the bezel stays open.
        c.key(press(Key::Tab, true, false));
        assert_eq!(c.key(press(Key::Esc, true, true)), vec![A::ClearSearch]);
        // A second Esc (bezel visible, not searching) also hides and
        // cancels: the armed paste is consumed either way.
        c.role(Role::Main, false);
        assert_eq!(c.key(press(Key::Esc, true, false)), vec![A::HideBezel]);
        assert!(c.key(ctrl_up(true)).is_empty());
    }

    #[test]
    fn enter_pastes_once_and_hides() {
        let mut c = core();
        c.role(Role::Main, false);
        assert_eq!(
            c.key(press(Key::Return, true, false)),
            vec![A::RequestPaste, A::HideBezel]
        );
        assert!(c.key(ctrl_up(true)).is_empty());
    }

    #[test]
    fn keys_are_ignored_while_bezel_hidden() {
        let mut c = core();
        assert!(c.key(press(Key::Letter('f'), false, false)).is_empty());
        assert!(c.key(press(Key::Digit(1), false, false)).is_empty());
    }

    #[test]
    fn arrows_and_digits() {
        let mut c = core();
        assert_eq!(c.key(press(Key::Left, true, false)), vec![A::StepForward]);
        assert_eq!(c.key(press(Key::Right, true, false)), vec![A::StepBack]);
        assert_eq!(c.key(press(Key::Up, true, false)), vec![A::StepForward]);
        assert_eq!(c.key(press(Key::Down, true, false)), vec![A::StepBack]);
        assert_eq!(c.key(press(Key::Digit(3), true, false)), vec![A::Jump(2)]);
        assert_eq!(
            c.key(press(Key::Digit(3), true, true)),
            vec![A::PushSearch('3')]
        );
    }

    #[test]
    fn digit_one_jumps_the_newest_and_zero_is_ignored() {
        let mut c = core();
        assert_eq!(c.key(press(Key::Digit(1), true, false)), vec![A::Jump(0)]);
        assert_eq!(c.key(press(Key::Digit(9), true, false)), vec![A::Jump(8)]);
        assert!(c.key(press(Key::Digit(0), true, false)).is_empty());
    }

    #[test]
    fn letters_drive_favorites_saves_and_store() {
        let mut c = core();
        assert_eq!(
            c.key(press(Key::Letter('f'), true, false)),
            vec![A::ToggleStore]
        );
        // hold shift with a shift press first
        assert_eq!(
            c.key(press(Key::Modifier(super::Modifier::Shift), true, false)),
            vec![]
        );
        assert_eq!(
            c.key(press(Key::Letter('f'), true, false)),
            vec![A::Favorite]
        );
        assert_eq!(
            c.key(press(Key::Letter('s'), true, false)),
            vec![A::Save { with_shift: true }]
        );
        // Other letters decide nothing; no mutation means no view publish.
        assert!(c.key(press(Key::Letter('x'), true, false)).is_empty());
    }

    #[test]
    fn chord_space_aborts_bezel() {
        let mut c = core();
        c.role(Role::Main, false);
        c.key(press(Key::Modifier(super::Modifier::Shift), true, false));
        c.key(press(Key::Modifier(super::Modifier::Ctrl), true, false));
        assert_eq!(c.key(press(Key::Space, true, false)), vec![A::HideBezel]);
        assert!(c.key(ctrl_up(true)).is_empty());
    }

    #[test]
    fn space_types_into_search() {
        let mut c = core();
        assert_eq!(
            c.key(press(Key::Space, true, true)),
            vec![A::PushSearch(' ')]
        );
    }

    #[test]
    fn chord_ignored_when_input_facts_say_not_ctrl() {
        let mut c = core();
        c.role(Role::Main, false);
        assert!(
            c.key(KeyInput {
                chord_uses_ctrl: false,
                ..ctrl_up(false)
            })
            .is_empty()
        );
    }

    #[test]
    fn chord_config_is_runtime_facts() {
        // The core holds no chord setting: the same core behaves two ways
        // depending on what the dispatch snapshot read.
        let mut c = core();
        c.role(Role::Main, false);
        assert!(
            c.key(KeyInput {
                chord_uses_ctrl: false,
                ..ctrl_up(false)
            })
            .is_empty()
        );
        c.role(Role::Main, false);
        assert_eq!(c.key(ctrl_up(false)), vec![A::RequestPaste]);
    }

    #[test]
    fn shortcut_policy_skips_while_visible_on_windows_shape() {
        let mut c = Core::new(ShortcutPolicy::SkipWhenVisible);
        assert!(c.role(Role::Main, true).is_empty());
        assert_eq!(c.role(Role::Main, false), vec![A::OpenBezel]);
    }

    #[test]
    fn disarm_consumes_a_lingering_arm() {
        let mut c = core();
        c.role(Role::Main, false);
        c.disarm();
        assert!(c.key(ctrl_up(false)).is_empty());
    }

    #[test]
    fn shift_release_clears_shift() {
        let mut c = core();
        assert!(
            c.key(press(Key::Modifier(super::Modifier::Shift), true, false))
                .is_empty()
        );
        assert_eq!(
            c.key(press(Key::Letter('f'), true, false)),
            vec![A::Favorite]
        );
        c.key(release(Key::Modifier(super::Modifier::Shift), true));
        assert_eq!(
            c.key(press(Key::Letter('f'), true, false)),
            vec![A::ToggleStore]
        );
    }

    #[test]
    fn return_fires_even_without_arm() {
        // The old worker sent the paste trigger unconditionally once the
        // bezel was visible; only the armed dedupe changed. Parity pin.
        let mut c = core();
        c.role(Role::Main, false);
        c.disarm();
        assert_eq!(
            c.key(press(Key::Return, true, false)),
            vec![A::RequestPaste, A::HideBezel]
        );
    }

    #[test]
    fn two_full_chord_cycles_paste_exactly_twice() {
        let mut c = core();
        c.role(Role::Main, false);
        assert_eq!(c.key(ctrl_up(false)), vec![A::RequestPaste]);
        c.role(Role::Main, false);
        assert_eq!(c.key(ctrl_up(false)), vec![A::RequestPaste]);
        assert!(c.key(ctrl_up(false)).is_empty());
    }

    #[test]
    fn digit_zero_is_ignored_while_the_bezel_is_open() {
        let mut c = core();
        assert!(c.key(press(Key::Digit(0), true, false)).is_empty());
    }

    #[test]
    fn other_modifiers_are_ignored() {
        let mut c = core();
        c.role(Role::Main, false);
        assert!(
            c.key(press(Key::Modifier(super::Modifier::Other), true, false))
                .is_empty()
        );
        assert!(
            c.key(release(Key::Modifier(super::Modifier::Other), true))
                .is_empty()
        );
        assert_eq!(c.key(ctrl_up(true)), vec![A::RequestPaste]);
    }

    #[test]
    fn windows_policy_gate_applies_to_walk_roles_too() {
        let mut c = Core::new(ShortcutPolicy::SkipWhenVisible);
        assert!(c.role(Role::Prev, true).is_empty());
        assert!(c.role(Role::Next, true).is_empty());
        // Hidden walk roles do nothing under either policy.
        assert!(c.role(Role::Prev, false).is_empty());
    }

    #[test]
    fn backspace_edits_search_and_deletes_browsing() {
        let mut c = core();
        assert_eq!(c.key(press(Key::Backspace, true, true)), vec![A::PopSearch]);
        assert_eq!(
            c.key(press(Key::Backspace, true, false)),
            vec![A::DeleteSelected]
        );
        assert_eq!(
            c.key(press(Key::Delete, true, false)),
            vec![A::DeleteSelected]
        );
        // Delete works in search mode too: the query edits stay on backspace.
        assert_eq!(
            c.key(press(Key::Delete, true, true)),
            vec![A::DeleteSelected]
        );
        // While hidden nothing fires (the visibility gate owns this).
        assert!(c.key(press(Key::Delete, false, false)).is_empty());
        assert!(c.key(press(Key::Backspace, false, false)).is_empty());
    }
}
