//! Self-paste: suppression of clipboard changes caused by this app's own paste.
//!
//! Pure core + a caller-supplied clock; the capture watcher consults it
//! through its interface, never through internals.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The suppression window: how long after an app paste its signature reads as recent.
const DEFAULT_WINDOW: Duration = Duration::from_millis(1500);

pub struct Guard {
    window: Duration,
    inner: Mutex<Recent>,
}

#[derive(Default)]
struct Recent {
    content: Option<String>,
    at: Option<Instant>,
}

impl Guard {
    pub fn new() -> Self {
        Self::with_window(DEFAULT_WINDOW)
    }

    pub fn with_window(window: Duration) -> Self {
        Self {
            window,
            inner: Mutex::new(Recent::default()),
        }
    }

    /// Record this app's own paste; `content` suppresses capture for one window.
    pub fn mark(&self, content: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.content = Some(content.to_string());
        inner.at = Some(Instant::now());
    }

    /// True when `signature` was marked within the window.
    pub fn recent(&self, signature: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        matches!(
            (&inner.content, &inner.at),
            (Some(c), Some(at)) if c == signature && at.elapsed() < self.window
        )
    }
}
