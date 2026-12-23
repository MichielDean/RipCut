//! Window geometry decisions: restore-with-heal, and a settled resize burst
//! converted to the next `WindowSize` patch. The decisions are pure and
//! testable; the window operation and the settings commit stay with the
//! window hookup in lib.rs (the window ops are injected from there).

use crate::settings::WindowSize;

/// Restores a stored window size: applies the clamped size, and heals a
/// legacy below-min value in the same step. Returns the healed size to
/// commit when it differs from the stored one — the caller commits it as
/// one `FieldPatch::WindowSize` — or `None` when there is nothing new to
/// write (or nothing stored at all). The injected `set_size` closure is
/// the real window operation; a failure there is the caller's to warn
/// about, and does not change the heal answer.
pub(crate) fn restore(
    stored: Option<WindowSize>,
    mut set_size: impl FnMut((usize, usize)) -> Result<(), ()>,
) -> Option<WindowSize> {
    let stored = stored?;
    let healed = stored.clamped();
    let _ = set_size((healed.width, healed.height));
    if healed != stored {
        Some(healed)
    } else {
        None
    }
}

/// One settled resize burst: decide whether it converts to a patch worth
/// committing. Converts the physical pixels to logical pixels by the window
/// scale factor and returns `Some(size)` when the result differs from the
/// stored value — the restore's own echo arrives here too, and committing
/// an unchanged value is nothing worth a write. `current` is `None` when
/// no size is stored yet.
pub(crate) fn settled(
    current: Option<WindowSize>,
    scale: f64,
    physical: (u32, u32),
) -> Option<WindowSize> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn size(w: usize, h: usize) -> WindowSize {
        WindowSize {
            width: w,
            height: h,
        }
    }

    // Restore with nothing stored: nothing set, nothing to commit.
    #[test]
    fn restore_nothing_stored_sets_nothing() {
        let mut calls = 0;
        let commit = restore(None, |_| {
            calls += 1;
            Ok(())
        });
        assert_eq!(calls, 0);
        assert_eq!(commit, None);
    }

    // A stored value already within the minimums: applies it, and there
    // is nothing new to commit (no heal).
    #[test]
    fn restore_valid_size_applies_and_commits_nothing() {
        let mut applied: Option<(usize, usize)> = None;
        let commit = restore(Some(size(800, 600)), |s| {
            applied = Some(s);
            Ok(())
        });
        assert_eq!(applied, Some((800, 600)));
        assert_eq!(commit, None);
    }

    // A legacy below-min value heals: the clamped size is what the window
    // receives, and the healed size is the patch to rewrite valid.
    #[test]
    fn restore_below_min_heals_to_clamped() {
        let stored = size(1, 1);
        let mut applied: Option<(usize, usize)> = None;
        let commit = restore(Some(stored), |s| {
            applied = Some(s);
            Ok(())
        });
        use crate::settings::{MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH};
        assert_eq!(applied, Some((MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT)));
        assert_eq!(commit, Some(stored.clamped()));
    }

    // A set_size failure does not change the heal answer: the healed size
    // is still the patch to commit (the caller warns and retries next
    // launch).
    #[test]
    fn restore_set_failure_still_heals() {
        let stored = size(1, 1);
        let commit = restore(Some(stored), |_| Err(()));
        assert_eq!(commit, Some(stored.clamped()));
    }

    // A settled burst converts physical pixels with the scale factor.
    #[test]
    fn settled_converts_with_scale() {
        assert_eq!(
            settled(Some(size(100, 100)), 2.0, (1600, 1200)),
            Some(size(800, 600))
        );
    }

    // The restore's own echo: a burst equal to the stored value applies
    // nothing.
    #[test]
    fn settled_unchanged_value_is_no_patch() {
        assert_eq!(settled(Some(size(800, 600)), 2.0, (1600, 1200)), None);
    }

    // No stored value yet: the first settled burst is a patch.
    #[test]
    fn settled_with_no_stored_value_is_a_patch() {
        assert_eq!(settled(None, 1.0, (500, 400)), Some(size(500, 400)));
    }
}
