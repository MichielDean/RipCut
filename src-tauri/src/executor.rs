//! The executor: the one place each keyrouter::Action gets meaning.
//!
//! Route-emitted actions, webview bezel commands, and the tray all
//! interpret keys through the functions here. Deliberately thin: state
//! decisions live in the router core (keyrouter::Core); this module
//! performs what the router decided — the paste seam, the paste-bridge
//! trigger — once, behind one name.

use tauri::{AppHandle, Emitter, Manager};

use crate::keyhook::{self, KeyEvent};
use crate::keyrouter;
use crate::state::{AppState, StoreView};
use std::path::PathBuf;

use crate::events;

/// The real bezel visibility at dispatch time: the frontend is the only
/// source of truth for whether the bezel overlay is on screen.
fn bezel_visible(app: &AppHandle<tauri::Wry>) -> bool {
    app.get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false))
        .unwrap_or(false)
}

fn run_locked<F>(app: &AppHandle<tauri::Wry>, route: F)
where
    F: FnOnce(&mut keyrouter::Core) -> Vec<keyrouter::Action>,
{
    let actions = {
        let router = app.state::<crate::RouterCell>();
        let mut core = crate::sync::lock(&router.0);
        route(&mut core)
    };
    // Execute with the core lock released: the executor touches the window
    // event loop and must not serialize behind (or under) the router lock.
    execute_actions(app, &actions);
}

/// The shortcut/portal dispatch entry point: snapshot the bezel, run the
/// role through the router core, execute with the core lock released.
/// The Windows skip-while-visible rule for shortcut-sourced roles lives in
/// the router core (ShortcutPolicy), not here.
pub(crate) fn dispatch_role(app: &AppHandle<tauri::Wry>, role: keyrouter::Role) {
    let bezel_visible = bezel_visible(app);
    run_locked(app, |core| core.role(role, bezel_visible));
}

/// The key-stream dispatch entry point: translate the raw event, snapshot
/// the real window/search state, run the core, execute.
pub(crate) fn dispatch_key(app: &AppHandle<tauri::Wry>, event: KeyEvent) {
    let keyhook::KeyEvent { is_press, vk } = event;
    // always-on (release builds included): the mac e2e diagnosis depends
    // on seeing which key events the tap stream actually delivers
    #[cfg(target_os = "macos")]
    crate::diag::app_log(
        app,
        &format!("dispatch_key: press={} vk={vk:#06x}", is_press),
    );

    let Some(code) = key_from_vk(vk) else {
        return;
    };
    let bezel_visible = bezel_visible(app);
    let searching = bezel_visible && app.state::<AppState>().view().searching;
    // The dictating fact is the live-take state at dispatch time: the
    // cancel gesture discards a take even while the bezel is hidden.
    let dictating = app
        .state::<crate::dictation::DictationState>()
        .is_recording();
    // The run-time settings facts ride the input: one snapshot read, so a
    // rebinding is in effect for the very next dispatch, with no
    // refresh-before-consult choreography the callers must keep straight.
    let facts = router_facts(app);
    run_locked(app, |core| {
        core.key(keyrouter::KeyInput {
            code,
            is_press,
            bezel_visible,
            searching,
            chord_uses_ctrl: facts.chord_uses_ctrl,
            cancel_is_space: facts.cancel_is_space,
            dictating,
        })
    });
}

/// The run-time settings facts the router core consumes per dispatch:
/// whether the configured chord is ctrl-flavoured, and whether the cancel
/// gesture is space. Snapshotted once per dispatch, exactly like the
/// window facts — the settings module's "observed on the next read" rule
/// (see GLOSSARY.md: Settings) applied at the dispatch seam.
struct RouterFacts {
    chord_uses_ctrl: bool,
    cancel_is_space: bool,
}

fn router_facts(app: &AppHandle<tauri::Wry>) -> RouterFacts {
    app.state::<crate::settings::SettingsCell>()
        .with(|s| RouterFacts {
            chord_uses_ctrl: chord_uses_ctrl(s),
            cancel_is_space: s.cancel_is_space(),
        })
}

/// Whether the configured chord is a ctrl-flavoured chord: the ctrl keyup
/// falls through as the chord release only then. Cmd-flavoured chords
/// release the same way — the daemon maps the chord-modifier stream
/// through the ctrl vk — so every spelling the grammar accepts
/// (cmd, command, meta, super, win) participates; the structure, not a
/// second hand-parsed string, decides.
fn chord_uses_ctrl(settings: &crate::settings::Settings) -> bool {
    use crate::settings::HotkeyModifier;
    settings
        .main_hotkey()
        .is_some_and(|h| h.uses(HotkeyModifier::Ctrl) || h.uses(HotkeyModifier::Cmd))
}

/// Adapter: daemon/hook stream event → router input. The vk modules are
/// identical across platforms, so one mapping serves all.
fn key_from_vk(vk: u32) -> Option<keyrouter::Key> {
    use keyhook::vk;
    Some(match vk {
        vk::ESC => keyrouter::Key::Esc,
        vk::TAB => keyrouter::Key::Tab,
        vk::RETURN => keyrouter::Key::Return,
        vk::BACKSPACE => keyrouter::Key::Backspace,
        vk::DELETE => keyrouter::Key::Delete,
        vk::SPACE => keyrouter::Key::Space,
        vk::LEFT => keyrouter::Key::Left,
        vk::UP => keyrouter::Key::Up,
        vk::RIGHT => keyrouter::Key::Right,
        vk::DOWN => keyrouter::Key::Down,
        vk::SHIFT_L | vk::SHIFT_R => keyrouter::Key::Modifier(keyrouter::Modifier::Shift),
        vk::CTRL_L | vk::CTRL_R => keyrouter::Key::Modifier(keyrouter::Modifier::Ctrl),
        // Values are the Windows virtual-key numeric space; every adapter
        // (daemon hook, mac placeholder, linux stub) maps into it.
        vk::ALT_L | vk::ALT_R | vk::LWIN => keyrouter::Key::Modifier(keyrouter::Modifier::Other),
        _ => {
            use keyrouter::Key;
            if let Some(letter) = vk::letter(vk) {
                Key::Letter(letter)
            } else {
                let digit = vk::digit(vk)?;
                Key::Digit(digit)
            }
        }
    })
}

pub(crate) fn emit_view(app: &tauri::AppHandle<tauri::Wry>, state: &AppState) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.emit(events::VIEW_EVENT, state.view());
    }
}

fn hide_main_window(app: &tauri::AppHandle<tauri::Wry>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

/// The paste seam: disarm the router core, then trigger the paste bridge.
/// Every paste entry point goes through here so the exactly-once rule
/// (ADR 0001) holds regardless of origin: chord release, webview Enter,
/// or the e2e release dispatch.
pub(crate) fn request_paste(app: &tauri::AppHandle<tauri::Wry>) {
    crate::sync::lock(&app.state::<crate::RouterCell>().0).disarm();
    crate::diag::app_log(app, "paste disarmed (paste request dispatched)");
    let paste_tx = app.state::<crate::PasteTx>().0.clone();
    let tx = crate::sync::lock(&paste_tx).clone();
    match tx {
        Some(tx) => {
            let _ = tx.send(());
        }
        None => log::warn!("paste bridge trigger unavailable; paste dropped"),
    }
}

fn open_bezel(app: &tauri::AppHandle<tauri::Wry>, state: &AppState) {
    if let Some(window) = app.get_webview_window("main") {
        // The bezel is a fixed overlay: always centered before showing.
        let _ = window.center();
        #[cfg(target_os = "windows")]
        crate::capture_foreground();
        emit_view(app, state);
        window.show().ok();
        #[cfg(target_os = "macos")]
        window.set_focus().ok();
        // The bezel-focus fact decides focus: sessions with a RECORD key
        // stream own every key and keep the bezel unfocused; the
        // focused-webview sessions (Wayland, X11 without RECORD) take
        // focus so the webview's key handlers drive digits/arrows/Enter.
        #[cfg(target_os = "linux")]
        if crate::keyhook::bezel_focus_in_webview() {
            window.set_focus().ok();
        }
    }
}

/// The Save action: S writes the selected entry to Desktop. Shift+S
/// additionally removes it, through the composed state method so the
/// saved entry and the removed entry are the same entry, and removal
/// lands only on a successful save.
fn save_composed(state: &AppState, with_shift: bool) -> Option<PathBuf> {
    if with_shift {
        state.save_selected_and_remove()
    } else {
        state.save_selected_to_file()
    }
}

/// What the executor does with the bezel's actions: which effect each
/// decision triggers, in order. Whether decisions live in the router
/// core; which actions publish a view snapshot lives on the Action type
/// itself.
/// The dictation-chord dispatch entry point (press and release, from the
/// shortcut handler or the Wayland portal): snapshot the mode and the
/// recording fact, run the core's dictation latch, execute.
pub(crate) fn dispatch_dictate(app: &AppHandle<tauri::Wry>, is_press: bool) {
    let mode = app
        .state::<crate::settings::SettingsCell>()
        .with(|s| s.dictation_mode());
    run_locked(app, |core| core.dictate(is_press, mode));
}

/// The resend chord dispatch (#198): press-only, no core state. The
/// recording fact gates the delivery — a live take holds the gesture
/// floor the same way the paste arm does under a take, so a resend
/// pressed mid-take is consumed by the core and delivers nothing.
pub(crate) fn dispatch_resend(app: &AppHandle<tauri::Wry>, is_press: bool) {
    if !is_press {
        return;
    }
    let dictating = app
        .state::<crate::dictation::DictationState>()
        .is_recording();
    run_locked(app, |core| core.resend(dictating));
}

/// The one resend execution path (#198): the dictation store's head,
/// re-pasted through the exact dictation delivery the fresh take used
/// (plan variant, history-skip rules — paste.rs keeps the keep-in-history
/// gate). No capture, no re-record: the head stays the head. An empty
/// slot (no take yet) logs and delivers nothing — the chord still
/// registered, doing nothing is the honest degradation.
pub(crate) fn perform_dictate_resend(app: &AppHandle<tauri::Wry>) {
    let text = app.state::<crate::dictation::DictationState>().last_text();
    match text {
        Some(text) => {
            crate::diag::app_log(app, "dictation resend dispatched");
            let delivery = app.clone();
            // the spawn's lifecycle rides stdout: "spawned" before the
            // thread starts, "done" on its return — a blocking-thread
            // panic between the logs would otherwise lose the whole
            // delivery between dispatch and write with no receipt
            // anywhere
            log::info!("resend: delivery spawned ({} chars)", text.len());
            tauri::async_runtime::spawn_blocking(move || {
                crate::paste::run_dictation_delivery(&delivery, text);
                log::info!("resend: delivery done");
            });
        }
        None => {
            crate::diag::app_log(app, "dictation resend skipped (empty slot)");
            log::info!("dictation resend: no last take to re-paste");
        }
    }
}

/// The dictation state emit helper: one payload shape (events.rs), used
/// by every dictation action so the frontend consumes one event. The
/// `token` field (nullable) ties the stage to the take that owns it: the
/// frontend drops token-bearing stages that are not the take it shows,
/// so a late result from an ended take never overwrites a live one's
/// pill. Each stage also logs a timestamped line
/// (`dictation stage: <stage>` with the token when known) beside the
/// pill's render receipt (`pill rendered: stage=<stage>`), so the e2e
/// drivers can measure the event→render flip from one file.
fn emit_dictation(
    app: &AppHandle<tauri::Wry>,
    stage: &str,
    error: Option<&str>,
    token: Option<u64>,
) {
    let payload = match token {
        Some(token) => serde_json::json!({ "stage": stage, "error": error, "token": token }),
        None => serde_json::json!({ "stage": stage, "error": error }),
    };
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

/// The five-minute auto-stop: a release that never arrives must end the
/// take (spec #193). The watchdog holds the starting generation token;
/// by the time it fires the token may be superseded or the take done —
/// both make it a no-op.
const DICTATION_AUTO_STOP: std::time::Duration = std::time::Duration::new(5 * 60, 0);

/// The tray "Dictate" toggle and the invoke-trigger seam for the Wayland
/// fallback (#202): start when nothing is live, stop through the exact
/// hotkey-release path when one is (#185 same-button stop). The pure
/// decision is unit-testable; the executor keeps the start/stop handlers.
fn dictate_toggle_action(live: bool) -> &'static str {
    if live { "stop" } else { "start" }
}

/// The toggle execution: one tray/invoke click on the dictation surface.
/// Neither half touches the router core's dictate latch — the latch pairs
/// key presses with releases, semantics a button gesture does not carry.
pub fn perform_dictate_toggle(app: &tauri::AppHandle<tauri::Wry>) {
    let live = app
        .try_state::<crate::dictation::DictationState>()
        .map(|s| s.is_recording())
        .unwrap_or(false);
    let action = dictate_toggle_action(live);
    crate::diag::app_log(app, &format!("dictation toggle: {action}"));
    if action == "stop" {
        perform_dictate_stop(app);
    } else {
        perform_dictate_start(app);
    }
}

/// The invoke form of the tray toggle: the pill frontend and the e2e
/// drivers share the exact dispatch the tray menu runs.
#[tauri::command]
pub fn dictate_toggle(app: AppHandle<tauri::Wry>) {
    perform_dictate_toggle(&app);
}

fn perform_dictate_start(app: &AppHandle<tauri::Wry>) {
    let state = app.state::<crate::dictation::DictationState>();
    // The endpoint resolves before the mic opens: the first-run state
    // (empty settings URL, decision #187) shows the 'not configured' pill
    // with the settings pointer, and the network is never touched.
    match crate::dictation::resolve_endpoint(app) {
        Ok(_) => {}
        Err(unconfigured) => {
            log::error!("dictation start blocked: {unconfigured}");
            crate::pill::show_for_take(app);
            emit_dictation(app, "error", Some(&unconfigured), None);
            crate::pill::dismiss_on_stage(app, "error");
            return;
        }
    }
    // The pill appears the moment a take begins (decision: visible only
    // during takes) — success or failure both deserve it.
    crate::pill::show_for_take(app);
    // The level tap: throttled RMS samples straight off the capture
    // callback onto the event channel. The pill's waveform consumes it.
    // One log line per ~1s of samples rides along in the same debug log,
    // so the e2e drivers can assert the waveform fed off real levels.
    let level_app = app.clone();
    let sample_seq = std::sync::atomic::AtomicU32::new(0);
    let sink: crate::dictation::capture::LevelSink = Box::new(move |level: f32| {
        // a failed emit drops one sample; the next one lands 33ms later
        let _ = level_app.emit(
            crate::events::DICTATION_LEVEL_EVENT,
            serde_json::json!({ "level": level }),
        );
        // the first audible sample grows the pill: compact start, live
        // waveform once the mic actually produces audio
        let n = sample_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if n == 0 {
            crate::pill::expand_to_full(&level_app);
        }
        if n.is_multiple_of(30) {
            crate::diag::app_log(
                &level_app,
                &format!("dictation level: sample={n} level={level:.3}"),
            );
        }
    });
    // The remembered device comes from the live settings (empty = the
    // system default); a vanished device errors into the same visible
    // start-failure lane as a dead mic.
    let device = app
        .state::<crate::settings::SettingsCell>()
        .with(|s| s.dictation_device());
    match state.start_take(Some(sink), device) {
        Ok(token) => {
            emit_dictation(app, "recording", None, Some(token));
            // The watchdog: one lightweight runtime task per take, not a
            // parked OS thread. It only acts while its take is still the
            // live one; a stale watchdog no-ops.
            let watchdog = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(DICTATION_AUTO_STOP).await;
                if let Err(e) = crate::dictation::auto_stop(&watchdog, token).await {
                    log::error!("dictation auto-stop after 5 min failed: {e}");
                }
            });
        }
        Err(e) => {
            // Mic TCC denial, no device, stream failure: visibly degraded
            // (the event is the degradation surface; the pill renders the
            // error and self-dismisses), never a crash. No take was
            // created, so no token rides the emit.
            log::error!("dictation start failed: {e}");
            emit_dictation(app, "error", Some(&e), None);
            crate::pill::dismiss_on_stage(app, "error");
        }
    }
}

fn perform_dictate_stop(app: &AppHandle<tauri::Wry>) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = handle.state::<crate::dictation::DictationState>();
        // The latch can outrun reality (a failed start leaves no take);
        // a release with nothing live stays silent instead of erroring
        // twice for one failure.
        if !state.is_recording() {
            log::info!("dictation: release with no live take (nothing to stop)");
            return;
        }
        // The token is the take identity the stage emit carries: a late
        // result from THIS take must never paint over (or hide at) the
        // pill a newer take owns, so every emit below is dropped when a
        // different take is live by the time the result lands.
        let token = state.live_token();
        emit_dictation(&handle, "stopping", None, token);
        match crate::dictation::release_take_and_deliver(&handle, &state).await {
            Ok(crate::dictation::TakeOutcome::Delivered(_)) => {
                if let Err(live) = stale_result(&state, token) {
                    log::info!(
                        "dictation: delivered emit from take {token:?} suppressed (take {live} is live)"
                    );
                } else {
                    emit_dictation(&handle, "delivered", None, token);
                    crate::pill::dismiss_on_stage(&handle, "delivered");
                }
            }
            Ok(crate::dictation::TakeOutcome::Discarded {
                reason,
                capture_failure,
            }) => {
                // a broken capture route (stream error) is an error the
                // user must see — especially when the default device is
                // the route that broke; a silent take stays the quiet
                // discard it is
                if let Err(live) = stale_result(&state, token) {
                    log::info!(
                        "dictation: discard emit from take {token:?} suppressed (take {live} is live)"
                    );
                    return;
                }
                if capture_failure {
                    log::error!("dictation capture failed: {reason}");
                    emit_dictation(&handle, "error", Some(&reason), token);
                    crate::pill::dismiss_on_stage(&handle, "error");
                } else {
                    log::info!("dictation take discarded ({reason})");
                    emit_dictation(&handle, "discarded", None, token);
                    crate::pill::dismiss_on_stage(&handle, "discarded");
                }
            }
            Err(e) => {
                log::error!("dictation stop/transcribe failed: {e}");
                // The server-down state is its own visible stage: the
                // bounded retry already ran its cooldown/backoff inside
                // the transport, and the pill shows the server-not-
                // responding state (no further auto-retries land behind
                // the user's back).
                let stage = if crate::dictation::transport::server_unavailable(&e) {
                    "unavailable"
                } else {
                    "error"
                };
                if let Err(live) = stale_result(&state, token) {
                    log::info!(
                        "dictation: {stage} emit from take {token:?} suppressed (take {live} is live)"
                    );
                } else {
                    emit_dictation(&handle, stage, Some(&e), token);
                    crate::pill::dismiss_on_stage(&handle, stage);
                }
            }
        }
    });
}

/// Whether an ended take's result may still emit: it goes through when
/// nothing is live (no one to paint over), and when the live take is the
/// one that just ended (the supersede race lost, the release already
/// landed). A different live take means the pill belongs to it — Err
/// carries the live token for the log. Pure decision, unit-tested; the
/// state access wraps `DictationState::live_token`.
fn stale_emit(ended: Option<u64>, live: Option<u64>) -> Result<(), u64> {
    match live {
        None => Ok(()),
        Some(live) => match ended {
            Some(token) if token != live => Err(live),
            _ => Ok(()),
        },
    }
}

fn stale_result(state: &crate::dictation::DictationState, ended: Option<u64>) -> Result<(), u64> {
    stale_emit(ended, state.live_token())
}

/// The dev invoke triggers and the pill's buttons share these commands, so
/// a stop or cancel from the pill routes through the identical path the
/// hotkey uses (ticket #197: no separate cancel path).
#[tauri::command]
pub fn dictate_cancel(app: AppHandle<tauri::Wry>) {
    perform_dictate_cancel(&app);
}

/// The pill's click-to-stop: the lenient stop path with stage emits — the
/// exact behavior of the hotkey's release, never the strict dev trigger
/// (whose failures were invisible: an error without an event).
#[tauri::command]
pub fn dictate_pill_stop(app: AppHandle<tauri::Wry>) {
    perform_dictate_stop(&app);
}

/// The pill's render receipt: stage-level analog of `report_view`. One
/// logged line per rendered pill stage is the e2e view-receipt chain for
/// the pill states (ripcut-debug.log, `pill rendered: stage=…`).
#[tauri::command]
pub fn report_pill(app: AppHandle, stage: String) {
    crate::diag::app_log(
        &app,
        &format!(
            "pill rendered: stage={stage} app={}",
            env!("CARGO_PKG_VERSION")
        ),
    );
}

fn perform_dictate_cancel(app: &AppHandle<tauri::Wry>) {
    // A cancel with nothing live (a release already in flight) is a
    // no-op: emitting `cancelled` after `stopping` would flip the pill
    // backwards through its stages.
    let state = app.state::<crate::dictation::DictationState>();
    if !state.is_recording() {
        log::info!("dictation: cancel with no live take (nothing to cancel)");
        return;
    }
    // the token read before cancel_take is the take's identity: cancel
    // invalidates the generation, so the live token would read None after
    let token = state.live_token();
    state.cancel_take();
    log::info!("dictation take cancelled (discard gesture)");
    emit_dictation(app, "cancelled", None, token);
    crate::pill::dismiss_on_stage(app, "cancelled");
}

pub(crate) fn execute_actions(app: &tauri::AppHandle<tauri::Wry>, actions: &[keyrouter::Action]) {
    if actions.is_empty() {
        return;
    }
    let state = app.state::<AppState>();
    for action in actions {
        match action {
            keyrouter::Action::OpenBezel => {
                // state-transition receipts: the harness's beat verdicts
                // read these lines (ripcut-debug.log), so a desynced bezel
                // state — the driver believing the bezel open while the
                // app had it closed/disarmed — is diagnosable directly
                crate::diag::app_log(app, "bezel shown (armed)");
                open_bezel(app, &state);
            }
            keyrouter::Action::Cycle => {
                if app.get_webview_window("main").is_some() {
                    state.step_back();
                    emit_view(app, &state);
                }
            }
            keyrouter::Action::HideBezel => {
                crate::diag::app_log(app, "bezel hidden (disarmed)");
                hide_main_window(app);
            }
            keyrouter::Action::RequestPaste => request_paste(app),
            keyrouter::Action::ToggleSearch => {
                let _ = state.toggle_search();
            }
            keyrouter::Action::ClearSearch => {
                state.clear_search();
            }
            keyrouter::Action::PushSearch(c) => {
                let _ = state.push_search_char(*c);
            }
            keyrouter::Action::PopSearch => {
                let _ = state.pop_search_char();
            }
            keyrouter::Action::StepBack => state.step_back(),
            keyrouter::Action::StepForward => state.step_forward(),
            keyrouter::Action::Jump(n) => state.jump(*n),
            keyrouter::Action::Favorite => {
                let _ = state.favorite_selected();
            }
            keyrouter::Action::Save { with_shift } => match save_composed(&state, *with_shift) {
                Some(path) => log::info!("clipping saved: {}", path.display()),
                None => log::error!("clipping save failed"),
            },
            keyrouter::Action::ToggleStore => {
                let _ = state.toggle_store();
            }
            keyrouter::Action::DeleteSelected => {
                state.delete_selected();
            }
            keyrouter::Action::DictateStart => perform_dictate_start(app),
            keyrouter::Action::DictateStop => perform_dictate_stop(app),
            keyrouter::Action::DictateCancel => perform_dictate_cancel(app),
            keyrouter::Action::ResendLast => perform_dictate_resend(app),
        }
    }
    // The one emit rule: mutation publishes its own snapshot.
    if actions.iter().any(keyrouter::Action::mutates_view) {
        emit_view(app, &state);
    }
}

#[cfg(test)]
mod dictate_toggle_tests {
    use super::dictate_toggle_action;

    #[test]
    fn the_same_button_stops_a_live_take() {
        // #185 semantics on a button surface: the trigger that started the
        // take is the trigger that stops it
        assert_eq!(dictate_toggle_action(true), "stop");
    }

    #[test]
    fn an_idle_surface_starts_a_take() {
        assert_eq!(dictate_toggle_action(false), "start");
    }
}

#[cfg(test)]
mod stale_emit_tests {
    use super::stale_emit;

    #[test]
    fn a_late_result_from_an_older_take_is_suppressed() {
        // take B (token 2) superseded take A's release: A's result lands
        // while B is live — the emit drops, so B's pill (and its
        // dismissal window) is never painted over by A
        assert_eq!(stale_emit(Some(1), Some(2)), Err(2));
    }

    #[test]
    fn results_go_through_for_the_current_or_absent_take() {
        assert!(stale_emit(Some(2), Some(2)).is_ok());
        assert!(stale_emit(None, None).is_ok());
        assert!(stale_emit(Some(1), None).is_ok());
    }
}

#[cfg(test)]
mod chord_tests {
    use super::chord_uses_ctrl;
    use crate::settings::settings_with;

    #[test]
    fn every_accepted_cmd_spelling_releases_the_chord() {
        // the grammar accepts these; the chord-release policy must read the
        // same parse or a registered hotkey silently never fires
        for spelling in [
            "Cmd+Shift+V",
            "Meta+Shift+V",
            "Super+Shift+V",
            "Command+Shift+V",
        ] {
            assert!(
                chord_uses_ctrl(&settings_with(
                    spelling,
                    "Ctrl+Shift+Left",
                    "Ctrl+Shift+Right"
                )),
                "{spelling} must count as ctrl-flavoured"
            );
        }
    }

    #[test]
    fn alt_only_chords_do_not_release_on_ctrl() {
        assert!(!chord_uses_ctrl(&settings_with(
            "Alt+Shift+V",
            "Ctrl+Shift+Left",
            "Ctrl+Shift+Right"
        )));
    }
}

#[cfg(test)]
mod emit_rule_tests {
    use crate::keyrouter::Action as A;

    #[test]
    fn store_view_mutations_publish_a_snapshot() {
        for a in [
            A::Cycle,
            A::ToggleSearch,
            A::ClearSearch,
            A::PushSearch('x'),
            A::PopSearch,
            A::StepBack,
            A::StepForward,
            A::Jump(3),
            A::Favorite,
            A::Save { with_shift: false },
            A::ToggleStore,
            A::DeleteSelected,
        ] {
            assert!(a.mutates_view(), "{a:?} must publish the view");
        }
    }

    #[test]
    fn non_mutating_actions_publish_nothing() {
        for a in [A::OpenBezel, A::HideBezel, A::RequestPaste] {
            assert!(!a.mutates_view(), "{a:?} decides nothing for the bezel");
        }
    }
}

#[cfg(test)]
mod save_composed_tests {
    use super::save_composed;
    use crate::state::{AppState, testutil};

    /// The Save action's routing: the plain variant saves only; the shift
    /// variant routes through the composed state method and removes the
    /// saved entry.
    #[test]
    fn shift_save_removes_the_entry_plain_save_keeps_it() {
        let dir = testutil::temp_dir("execsave");
        for (with_shift, remaining) in [(true, 1usize), (false, 2usize)] {
            let s = AppState::with_limits(5);
            s.open(testutil::save(&dir));
            assert!(s.push_history("kept".into()));
            assert!(s.push_history("saved body".into()));
            let path = save_composed(&s, with_shift);
            assert!(path.is_some(), "shift={with_shift}: save must succeed");
            assert_eq!(s.view().items.len(), remaining);
        }
        testutil::clean(&dir);
    }
}

// ── Focused bezel: the webview owns bezel keys while focused ──
// The frontend is a dumb transport: it forwards the raw key identity plus
// modifier facts to `bezel_key`, which consults the router core — the one
// interpreter — so the webview path and the key-stream path stay identical
// by construction (ADR 0001: every key crosses one dispatcher).

use serde::Deserialize;

#[derive(Deserialize)]
pub struct BezelKeyInput {
    key: String,
    ctrl: bool,
    meta: bool,
    alt: bool,
}

/// Adapter: webview key identity → router key. Modifier-dressed characters
/// are dropped — the core keys off its own chord tracking, and a ctrl/meta
/// combination is not a bezel command. Single characters normalize to
/// lowercase so the core's favorites/save/store semantics key on identity,
/// not on shift spelling.
fn key_from_webview(input: &BezelKeyInput) -> Option<keyrouter::Key> {
    use keyrouter::{Key, Modifier};
    if matches!(
        input.key.as_str(),
        "Shift" | "Control" | "Meta" | "Alt" | "CapsLock"
    ) {
        return Some(Key::Modifier(Modifier::Other));
    }
    if input.ctrl || input.meta || input.alt {
        // The mac chord holds Cmd+Shift while the bezel is focused, so the
        // webview receives the chord-dressed command keys (ArrowLeft etc.)
        // that ARE bezel commands; only characters keep the modifier drop
        // (Cmd+Shift+<char> is a shortcut, never bezel text). Digits pass
        // chord-dressed too: the jump grammar (Cmd+Shift+<digit>) is a
        // command, not text.
        let named = matches!(
            input.key.as_str(),
            "ArrowLeft"
                | "ArrowRight"
                | "ArrowUp"
                | "ArrowDown"
                | "Tab"
                | "Enter"
                | "Escape"
                | "Backspace"
                | "Delete"
                | " "
        );
        let digit =
            input.key.len() == 1 && input.key.chars().next().is_some_and(|c| c.is_ascii_digit());
        if !named && !digit {
            return None;
        }
    }
    let mut chars = input.key.chars();
    let (c, rest) = (chars.next()?, chars.next());
    if input.key == "Escape" {
        return Some(Key::Esc);
    }
    Some(match input.key.as_str() {
        "Tab" => Key::Tab,
        "Enter" => Key::Return,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        " " => Key::Space,
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        _ if rest.is_none() => {
            if c.is_ascii_digit() {
                Key::Digit(c.to_digit(10)?)
            } else {
                Key::Letter(c.to_ascii_lowercase())
            }
        }
        _ => return None,
    })
}

/// Current bezel view: active store, items, selection.
#[tauri::command]
pub fn get_view(state: tauri::State<AppState>) -> StoreView {
    GET_VIEW_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    state.view()
}

/// How often the frontend invoked `get_view` this process run. The shots
/// mode counts this as its empty-bezel regression gate: the frontend
/// invokes `get_view` exactly once during wiring, so zero calls here means
/// its `listen`/`invoke` chain broke before the view ever loaded.
pub(crate) static GET_VIEW_CALLS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// The webview's render receipt: the frontend calls this for every view it
/// renders (initial load and each update). Its debug-log line is the
/// externally observable proof that the store state actually reached the
/// UI — the assertion source for the e2e ui-renders scenario, and the
/// absence-of-line signature for the empty-bezel class of bugs (a broken
/// IPC chain means no receipt ever lands).
#[tauri::command]
pub fn report_view(
    app: AppHandle,
    store: String,
    items: usize,
    selection: usize,
    searching: bool,
    query: String,
) {
    // The receipt mirrors the rendered badge exactly: counter = the UI's
    // min(selection + 1, items) / items.
    let counter = format!("{}/{}", (selection + 1).min(items), items);
    // The app version rides on every receipt, so an e2e driver can detect
    // a stale cached frontend rendering an old bundle against a newer
    // backend.
    crate::diag::app_log(
        &app,
        &format!(
            "view rendered: app={} store={store} items={items} selection={selection} counter={counter} searching={searching} query={:?}",
            env!("CARGO_PKG_VERSION"),
            query
        ),
    );
}

/// The webview's bezel key press, routed through the router core like every
/// other key source. The webview is focused, so the bezel is visible; the
/// searching fact is Rust-owned state, never something the frontend sends.
#[tauri::command]
pub fn bezel_key(app: AppHandle, input: BezelKeyInput) {
    // Release-build ground truth: every invoked identity is logged, so
    // a missing bezel step is diagnosable from ripcut-debug.log alone
    // (it runs in stores.json's dir).
    crate::diag::app_log(
        &app,
        &format!(
            "bezel_key received: key={:?} ctrl={} meta={} alt={}",
            input.key, input.ctrl, input.meta, input.alt
        ),
    );
    let Some(code) = key_from_webview(&input) else {
        #[cfg(target_os = "macos")]
        crate::diag::app_log(
            &app,
            &format!("bezel_key dropped by adapter: key={:?}", input.key),
        );
        return;
    };
    let bezel_visible = true;
    let searching = app.state::<AppState>().view().searching;
    // One snapshot, same as the hook path. The chord fact is inert here
    // (the webview never delivers modifier keys) but reading it costs
    // nothing; the cancel fact is the live settings value the core needs,
    // and the dictating fact keeps a webview-delivered Esc discarding a
    // live take like any other Esc.
    let facts = router_facts(&app);
    let dictating = app
        .state::<crate::dictation::DictationState>()
        .is_recording();
    run_locked(&app, |core| {
        core.key(keyrouter::KeyInput {
            code,
            is_press: true,
            bezel_visible,
            searching,
            chord_uses_ctrl: facts.chord_uses_ctrl,
            cancel_is_space: facts.cancel_is_space,
            dictating,
        })
    });
}

/// CI-only bezel-enter dispatch, same routing as the webview's bezel_key:
/// the runner stacks never deliver a Return keydown to the webview (the
/// debug log shows every ArrowRight while zero Enters), so the e2e driver
/// touches the e2e-bezel-enter sentinel and this fires the Enter through
/// the identical router core. Gated behind the same explicit
/// --e2e-watch-release flag as the release sentinel.
#[cfg(target_os = "macos")]
pub(crate) fn dispatch_enter_for_e2e(app: &AppHandle<tauri::Wry>) {
    dispatch_bezel_key_for_e2e(app, "Enter");
}

/// CI-only bezel-key dispatch, same routing as the webview's bezel_key:
/// System Events delivers bezel keys to the runner's focused app seconds
/// late or never (receipts observed arriving ~10s after the send), so the
/// e2e driver touches e2e-bezel-key with the key name as content and this
/// fires the identical router core. Gated behind the same explicit
/// --e2e-watch-release flag as the release sentinel.
#[cfg(target_os = "macos")]
pub(crate) fn dispatch_bezel_key_for_e2e(app: &AppHandle<tauri::Wry>, key: &str) {
    bezel_key(
        app.clone(),
        BezelKeyInput {
            key: key.into(),
            ctrl: false,
            meta: false,
            alt: false,
        },
    );
}
