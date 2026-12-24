//! Window geometry: the whole concept — restore-with-heal, the settled
//! resize burst, the echo suppression and the live settings commit —
//! behind one `attach` seam. The decisions (`restore`, `settled`) are
//! pure; the window operation and the settings registry calls happen here
//! too, through the two injected faces: `WindowOps` (the real window) and
//! `SettingsAccess` (the storage side), each with a real and a test
//! adapter. The wiring the two pure decisions used to orbit in lib.rs —
//! the settle worker, the heal commit, the scale conversion — is this
//! module's implementation now, testable through the same seam.

use std::sync::Arc;
use tauri::Manager;

use crate::settings::{self, FieldPatch, NoEffects, SettingsCell, WindowSize};

/// How long after the last resize event the settled size applies to the
/// settings store. A drag bursts hundreds of events; one burst is one
/// write. Tests inject their own settle_ms at the same seam; the values
/// the test helpers wait for are that injection's contract, not this
/// constant's.
const SETTLE_MS: u64 = 500;

// ————————————————————————————————————————————————————————————
// The two faces a dispatch crosses: the window and the storage side.
// ————————————————————————————————————————————————————————————

/// The window operations geometry performs. The production adapter speaks
/// to the real `WebviewWindow`; tests record calls through captures.
/// The window's set-size operation, boxed for the adapter shape.
type SetSizeOp = Box<dyn FnMut((usize, usize)) -> Result<(), ()> + Send>;

pub(crate) struct WindowOps {
    /// Set the window to a logical size; `Err` on an unavailable window
    /// operation (the heal still commits either way).
    pub(crate) set_size: SetSizeOp,
    /// The window's current scale factor; `None` when the read fails (the
    /// settle apply then does nothing — one failed scale read is not a
    /// setting worth a possibly-wrong value).
    pub(crate) scale_factor: Arc<dyn Fn() -> Option<f64> + Send + Sync>,
}

/// The storage side: the live stored size and the one commit path (the
/// settings registry's apply). The production adapter reads the managed
/// cells; tests run the same registry against owned cells.
pub(crate) trait SettingsAccess: Send + Sync {
    /// The stored size, if any.
    fn stored(&self) -> Option<WindowSize>;

    /// Applies one `WindowSize` patch through the settings registry: the
    /// size is a settings value like any other, so validation, persist and
    /// publish are the registry's, never this module's.
    fn commit(&self, size: WindowSize) -> Result<(), String>;
}

/// The production adapter: the managed settings cells.
struct ManagedSettings(tauri::AppHandle<tauri::Wry>);

impl SettingsAccess for ManagedSettings {
    fn stored(&self) -> Option<WindowSize> {
        self.0
            .state::<SettingsCell>()
            .with(|settings| settings.window_size)
    }

    fn commit(&self, size: WindowSize) -> Result<(), String> {
        let cell = self.0.state::<SettingsCell>();
        let rules = self.0.state::<settings::RulesCell>();
        let path = settings::settings_path(&self.0);
        settings::apply(
            &cell,
            &rules,
            path.as_ref(),
            FieldPatch::WindowSize(size),
            &mut NoEffects,
        )
        .map(|_| ())
    }
}

// ————————————————————————————————————————————————————————————
// The decisions (pure).
// ————————————————————————————————————————————————————————————

/// Restores a stored window size: applies the clamped size, and heals a
/// legacy below-min value in the same step. Returns the healed size to
/// commit when it differs from the stored one (None when there is nothing
/// new to write, or nothing stored at all) alongside the window
/// operation's outcome: the caller warns on a failure instead of silently
/// reopening at the config default forever, but the heal answer (and the
/// heal commit below it) is unchanged either way.
fn restore(
    stored: Option<WindowSize>,
    mut set_size: impl FnMut((usize, usize)) -> Result<(), ()>,
) -> (Option<WindowSize>, Result<(), ()>) {
    let Some(stored) = stored else {
        return (None, Ok(()));
    };
    let healed = stored.clamped();
    let set = set_size((healed.width, healed.height));
    let commit = if healed != stored { Some(healed) } else { None };
    (commit, set)
}

/// One settled resize burst: decide whether it converts to a patch worth
/// committing. Converts the physical pixels to logical pixels by the window
/// scale factor and returns `Some(size)` when the result differs from the
/// stored value — the restore's own echo arrives here too, and committing
/// an unchanged value is nothing worth a write. `current` is `None` when
/// no size is stored yet.
fn settled(current: Option<WindowSize>, scale: f64, physical: (u32, u32)) -> Option<WindowSize> {
    let size = WindowSize {
        width: (physical.0 as f64 / scale).round() as usize,
        height: (physical.1 as f64 / scale).round() as usize,
    };
    if current == Some(size) {
        None
    } else {
        Some(size)
    }
}

// ————————————————————————————————————————————————————————————
// The live wiring.
// ————————————————————————————————————————————————————————————

/// The handle `attach` returns: the resize feed to pipe the window's
/// events into, and (in tests) the settle worker's join handle.
pub(crate) struct Geometry {
    feed: std::sync::mpsc::Sender<(u32, u32)>,
    /// The settle worker's handle; joining is a test convenience (a
    /// production build drops the Geometry and the worker detaches).
    #[cfg_attr(not(test), allow(dead_code))]
    worker: std::thread::JoinHandle<()>,
}

impl Geometry {
    /// Feed one physical resize event into the settle worker. Keep the
    /// events coming during a drag; a quiet [`SETTLE_MS`] (or the
    /// injected test value) is what turns the burst into one commit.
    pub fn resized(&self, physical: (u32, u32)) {
        let _ = self.feed.send(physical);
    }
}

/// Attaches the whole geometry behavior to one window: restore the stored
/// size, heal a legacy below-min value, feed the resize burst into the
/// settle worker.
pub(crate) fn attach(
    access: Arc<dyn SettingsAccess>,
    mut ops: WindowOps,
    settle_ms: u64,
) -> Geometry {
    let stored = access.stored();
    let stored_text = format!("{stored:?}");

    // Restore (and self-heal a legacy below-min value in the same step):
    // the clamped size is exactly what the seam validates, so a value the
    // file carries below the minimum is applied once and rewritten valid.
    let (healed, set) = restore(stored, |(w, h)| (ops.set_size)((w, h)));
    if set.is_err() {
        // surface instead of silently reopening at the config default
        // forever: warn and leave the stored value for the next launch's
        // retry (the heal commit still applies)
        log::warn!("failed to restore settings window size {stored_text}");
    }
    if let Some(healed) = healed {
        let _ = access.commit(healed);
    }

    // Settle-apply: the resize burst feeds a channel; a worker keeps the
    // latest physical size and applies it once the burst has been quiet
    // for `settle_ms`. The restore's own echo arrives here too and applies
    // nothing (the settled decision drops an unchanged value).
    let (feed, rx) = std::sync::mpsc::channel::<(u32, u32)>();
    let settle = std::thread::spawn(move || {
        let mut latest = match rx.recv() {
            Ok(size) => size,
            Err(_) => return,
        };
        loop {
            match rx.recv_timeout(std::time::Duration::from_millis(settle_ms)) {
                Ok(size) => latest = size,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    apply_settled(&*access, ops.scale_factor.as_ref(), latest);
                    match rx.recv() {
                        Ok(size) => latest = size,
                        Err(_) => return,
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    Geometry {
        feed,
        worker: settle,
    }
}

/// One settled resize burst: convert to logical pixels and commit, unless
/// the live value already equals it (the restore's own echo arrives here
/// too, and committing an unchanged value is nothing worth a write).
fn apply_settled(
    access: &dyn SettingsAccess,
    scale_factor: &(dyn Fn() -> Option<f64> + Send + Sync),
    physical: (u32, u32),
) {
    let Some(scale) = scale_factor() else {
        return;
    };
    let Some(size) = settled(access.stored(), scale, physical) else {
        return;
    };
    if let Err(error) = access.commit(size) {
        // a persist failure surfaces in the log; the next drag retries it
        log::warn!("applying window size {:?}: {}", size, error);
    }
}

// ————————————————————————————————————————————————————————————
// The production wiring: the real window and the app handle.
// ————————————————————————————————————————————————————————————

/// Attaches the geometry behavior to the settings window: the managed
/// cells carry the storage side, the real window the operation side, and
/// the window's own resize events pipe into the handle's feed.
pub(crate) fn attach_real(
    app: &tauri::AppHandle<tauri::Wry>,
    window: &tauri::WebviewWindow<tauri::Wry>,
) {
    let access = Arc::new(ManagedSettings(app.clone()));
    let ops = {
        let for_size = window.clone();
        let for_scale = window.clone();
        WindowOps {
            set_size: Box::new(move |(w, h)| {
                let result = for_size
                    .set_size(tauri::LogicalSize::new(w as f64, h as f64))
                    .map_err(|_| ());
                if result.is_err() {
                    // surface instead of silently reopening at the config default
                    // forever: warn and leave the stored value for the next
                    // launch's retry (the heal commit below still applies)
                    log::warn!("failed to restore settings window size ({w}, {h})");
                }
                result
            }),
            scale_factor: Arc::new(move || for_scale.scale_factor().ok()),
        }
    };
    let geometry = attach(access, ops, SETTLE_MS);
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::Resized(size) = event {
            geometry.resized((size.width, size.height));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{MIN_WINDOW_WIDTH, RulesCell};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    fn size(w: usize, h: usize) -> WindowSize {
        WindowSize {
            width: w,
            height: h,
        }
    }

    /// The storage face for tests: the same registry the production
    /// adapter calls, against owned cells, with the commit count visible.
    struct OwnedSettings {
        cell: SettingsCell,
        rules: RulesCell,
        path: Option<PathBuf>,
        commits: AtomicUsize,
    }

    impl OwnedSettings {
        fn new(stored: Option<WindowSize>) -> Arc<Self> {
            Arc::new(Self {
                cell: SettingsCell::new(crate::settings::Settings {
                    window_size: stored,
                    ..crate::settings::Settings::default()
                }),
                rules: RulesCell::new(crate::exclusions::ExclusionRules::compile(&[])),
                path: None,
                commits: 0.into(),
            })
        }
    }

    impl SettingsAccess for OwnedSettings {
        fn stored(&self) -> Option<WindowSize> {
            self.cell.with(|s| s.window_size)
        }

        fn commit(&self, size: WindowSize) -> Result<(), String> {
            self.commits.fetch_add(1, Ordering::SeqCst);
            settings::apply(
                &self.cell,
                &self.rules,
                self.path.as_ref(),
                FieldPatch::WindowSize(size),
                &mut NoEffects,
            )
            .map(|_| ())
        }
    }

    impl OwnedSettings {
        fn commit_count(&self) -> usize {
            self.commits.load(Ordering::SeqCst)
        }
    }

    /// The recorded set_size attempts, visible to the test through the
    /// shared vec.
    type Recorder = std::sync::Arc<std::sync::Mutex<Vec<(usize, usize)>>>;

    /// The window face for tests: records set_size attempts. `recorder`
    /// survives the ops handoff so a test can assert what the window
    /// actually received.
    struct RecordingOps {
        scale: f64,
        set_size_fails: bool,
    }

    impl RecordingOps {
        fn new(scale: f64, set_size_fails: bool) -> Self {
            Self {
                scale,
                set_size_fails,
            }
        }

        fn into_ops(self) -> (WindowOps, Recorder) {
            let recordings = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let ops = WindowOps {
                set_size: Box::new({
                    let recordings = recordings.clone();
                    let fails = self.set_size_fails;
                    move |size| {
                        recordings.lock().unwrap().push(size);
                        if fails { Err(()) } else { Ok(()) }
                    }
                }),
                scale_factor: Arc::new(move || Some(self.scale)),
            };
            (ops, recordings)
        }
    }

    /// Reactive wait: poll the condition until it holds; a fixed sleep
    /// would be both flaky and slow.
    fn wait_for(mut condition: impl FnMut() -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        condition()
    }

    /// Polls the counter until it has been stable for `quiet_ms`: a
    /// negative assertion ("nothing more commits") cannot be waited for
    /// positively, so it is waited for by silence across the settle
    /// window instead of a sleep.
    fn wait_until_stable(counter: impl Fn() -> usize, quiet_ms: u64) -> usize {
        let mut last = counter();
        let mut since_change = Instant::now();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            std::thread::sleep(Duration::from_millis(5));
            let now = counter();
            if now != last {
                last = now;
                since_change = Instant::now();
            }
            if since_change.elapsed() >= Duration::from_millis(quiet_ms) {
                return last;
            }
            if Instant::now() > deadline {
                return last;
            }
        }
    }

    // ——— the pure decisions (unchanged contracts) ———

    #[test]
    fn restore_nothing_stored_sets_nothing() {
        let mut calls = 0;
        let (commit, set) = restore(None, |_| {
            calls += 1;
            Ok(())
        });
        assert_eq!(calls, 0);
        assert_eq!(commit, None);
        assert_eq!(set, Ok(()));
    }

    #[test]
    fn restore_valid_size_applies_and_commits_nothing() {
        let mut applied: Option<(usize, usize)> = None;
        let (commit, _) = restore(Some(size(800, 600)), |s| {
            applied = Some(s);
            Ok(())
        });
        assert_eq!(applied, Some((800, 600)));
        assert_eq!(commit, None);
    }

    #[test]
    fn restore_below_min_heals_to_clamped() {
        let stored = size(1, 1);
        let mut applied: Option<(usize, usize)> = None;
        let (commit, set) = restore(Some(stored), |s| {
            applied = Some(s);
            Ok(())
        });
        assert_eq!(applied, Some((MIN_WINDOW_WIDTH, stored.clamped().height)));
        assert_eq!(commit, Some(stored.clamped()));
        assert_eq!(set, Ok(()));
    }

    // A set_size failure is the caller's to warn about; the heal answer is
    // unchanged either way.
    #[test]
    fn restore_set_failure_still_heals() {
        let stored = size(1, 1);
        let (commit, set) = restore(Some(stored), |_| Err(()));
        assert_eq!(commit, Some(stored.clamped()));
        assert!(set.is_err());
    }

    #[test]
    fn settled_converts_with_scale() {
        assert_eq!(
            settled(Some(size(100, 100)), 2.0, (1600, 1200)),
            Some(size(800, 600))
        );
    }

    #[test]
    fn settled_unchanged_value_is_no_patch() {
        assert_eq!(settled(Some(size(800, 600)), 2.0, (1600, 1200)), None);
    }

    #[test]
    fn settled_with_no_stored_value_is_a_patch() {
        assert_eq!(settled(None, 1.0, (500, 400)), Some(size(500, 400)));
    }

    // ——— the live wiring, through the same seam ———

    // The restore applies the stored size on the window at attach time,
    // before any resize arrives.
    #[test]
    fn attach_restores_the_stored_size() {
        let access = OwnedSettings::new(Some(size(800, 600)));
        let (ops, recorder) = RecordingOps::new(2.0, false).into_ops();
        attach(access.clone(), ops, 60);
        assert_eq!(
            *recorder.lock().unwrap(),
            vec![(800, 600)],
            "the stored size went on the window"
        );
        assert_eq!(
            access.commit_count(),
            0,
            "a valid stored value commits nothing"
        );
    }

    // A drag bursts hundreds of events; one settled burst is one write.
    #[test]
    fn a_burst_coalesces_into_one_commit() {
        let access = OwnedSettings::new(None);
        let (ops, recorder) = RecordingOps::new(1.0, false).into_ops();
        let geometry = attach(access.clone(), ops, 150);
        geometry.resized((800, 600));
        geometry.resized((900, 700));
        geometry.resized((1000, 800));
        assert!(
            wait_for(
                || access.stored() == Some(size(1000, 800)),
                Duration::from_secs(2)
            ),
            "settled size never committed"
        );
        // The settle window was quiet at (1000, 800): after its stable span
        // the count stays at one — the intermediate sizes never won a settle.
        let settled_count = wait_until_stable(|| access.commit_count(), 300);
        assert_eq!(settled_count, 1, "the burst wrote more than once");
        assert_eq!(access.cell.snapshot().window_size, Some(size(1000, 800)));
        let _ = recorder;
    }

    // The restore's own echo: the burst equal to the stored value commits
    // nothing, so restore never rewrites its own echo.
    #[test]
    fn the_restore_echo_commits_nothing() {
        let access = OwnedSettings::new(Some(size(800, 600)));
        let (ops, _) = RecordingOps::new(2.0, false).into_ops();
        let geometry = attach(access.clone(), ops, 60);
        assert_eq!(
            access.commit_count(),
            0,
            "a valid stored value commits nothing"
        );
        geometry.resized((1600, 1200));
        // Wait by silence across the echo's settle span, then assert the
        // count never left zero.
        let settled_count = wait_until_stable(|| access.commit_count(), 300);
        assert_eq!(settled_count, 0, "the echo committed");
        assert_eq!(access.cell.snapshot().window_size, Some(size(800, 600)));
    }

    // A legacy below-min stored value heals on attach: the clamped size
    // goes on the window and the file carries the healed value.
    #[test]
    fn a_below_min_stored_value_heals_on_attach() {
        let access = OwnedSettings::new(Some(size(1, 1)));
        let (ops, recorder) = RecordingOps::new(1.0, false).into_ops();
        let _geometry = attach(access.clone(), ops, 60);
        assert_eq!(
            *recorder.lock().unwrap(),
            vec![(size(1, 1).clamped().width, size(1, 1).clamped().height)],
            "the clamped size went on the window"
        );
        assert_eq!(
            access.cell.snapshot().window_size,
            Some(size(1, 1).clamped())
        );
        assert_eq!(access.commit_count(), 1, "the heal committed once");
    }

    // The settle commit converts by the scale factor: physical 1600x1200
    // at scale 2.0 lands as the logical 800x600.
    #[test]
    fn the_settle_commit_converts_by_scale() {
        let access = OwnedSettings::new(Some(size(100, 100)));
        let (ops, _) = RecordingOps::new(2.0, false).into_ops();
        let geometry = attach(access.clone(), ops, 60);
        geometry.resized((1600, 1200));
        assert!(
            wait_for(
                || access.stored() == Some(size(800, 600)),
                Duration::from_secs(2)
            ),
            "converted size never committed"
        );
    }

    // A failed restore does not block the heal: the clamped size is still
    // what the file ends up with, and the next launch retries the set.
    #[test]
    fn a_failed_restore_still_commits_the_heal() {
        let access = OwnedSettings::new(Some(size(1, 1)));
        let (ops, recorder) = RecordingOps::new(1.0, true).into_ops();
        let _geometry = attach(access.clone(), ops, 60);
        assert_eq!(
            *recorder.lock().unwrap(),
            vec![(size(1, 1).clamped().width, size(1, 1).clamped().height)]
        );
        assert_eq!(
            access.cell.snapshot().window_size,
            Some(size(1, 1).clamped())
        );
        assert_eq!(
            access.commit_count(),
            1,
            "the heal committed despite the set failure"
        );
    }

    // The worker exits when the feed side disconnects: a closed window
    // leaves no thread waiting on a dead channel. Joining proves the
    // exit; the settled value from before the close stays committed.
    #[test]
    fn the_worker_exits_when_the_feed_disconnects() {
        let access = OwnedSettings::new(None);
        let (ops, _) = RecordingOps::new(1.0, false).into_ops();
        let geometry = attach(access.clone(), ops, 60);
        geometry.resized((800, 600)); // wake the worker out of its first recv
        assert!(
            wait_for(
                || access.stored() == Some(size(800, 600)),
                Duration::from_secs(2)
            ),
            "the woken size never settled"
        );
        // Close the window (the event pipe is its only sender): the
        // worker notices on its next recv and exits.
        let Geometry { feed, worker } = geometry;
        drop(feed);
        worker.join().expect("worker exited cleanly on disconnect");
    }
}
