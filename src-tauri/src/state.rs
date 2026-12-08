//! Clipboard history state: a capped VecDeque of text items, deduplicated
//! (re-copying moves an item to the front), plus the bezel selection index.

use std::collections::VecDeque;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

const MAX_ITEMS: usize = 100;
const POLL_INTERVAL: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HistoryItem {
    pub content: String,
}

#[derive(Default)]
pub struct AppState {
    inner: std::sync::Mutex<std::collections::VecDeque<HistoryItem>>,
}

type Guard<'a> = std::sync::MutexGuard<'a, VecDeque<HistoryItem>>;

impl AppState {
    fn lock(&self) -> Guard<'_> {
        self.inner.lock().unwrap()
    }

    pub fn push(&self, content: String) -> bool {
        let mut items = self.lock();
        if items.front().map(|f| f.content == content).unwrap_or(false) {
            return false;
        }
        if let Some(existing) = items.iter().position(|i| i.content == content) {
            items.remove(existing);
        }
        items.truncate(MAX_ITEMS - 1);
        items.push_front(HistoryItem { content });
        true
    }

    pub fn step_back(&self) {
        let mut items = self.lock();
        if !items.is_empty() {
            // Newest-first deque: stepping back in time brings the next-older
            // item to the front.
            items.rotate_left(1);
        }
    }

    pub fn selected_item(&self) -> Option<HistoryItem> {
        self.lock().front().cloned()
    }

    pub fn items_view(&self) -> Vec<HistoryItem> {
        self.lock().iter().cloned().collect()
    }

    pub fn clear(&self) {
        self.lock().clear();
    }
}

/// Paste into the focused app: the *selected* item is copied to the clipboard,
/// then Ctrl/Cmd+V is simulated. The bezel closes on release.
#[tauri::command]
pub fn get_history(state: tauri::State<AppState>) -> Vec<HistoryItem> {
    state.items_view()
}

/// Cancel the bezel from the frontend (Esc).
#[tauri::command]
pub fn cancel_bezel(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

/// Poll the clipboard for new text entries. Deduplicates consecutive copies.
/// Uses the tauri clipboard plugin so behavior matches writes elsewhere.
pub fn watch_clipboard(app: AppHandle, event_name: &str) {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    let mut last: Option<String> = None;
    loop {
        if let Ok(current) = app.clipboard().read_text() {
            let text = current.trim_end_matches('\n').to_string();
            if !text.trim().is_empty() && last.as_ref() != Some(&text) {
                let state: tauri::State<AppState> = app.state();
                if state.push(text.clone()) {
                    let _ = app.emit(event_name, state.items_view());
                }
            }
            last = Some(text);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

// Re-export for use in tests
#[allow(dead_code)]
pub fn max_items() -> usize {
    MAX_ITEMS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_copies_bubble_to_front() {
        let state = AppState::default();
        assert!(state.push("first".into()));
        assert!(state.push("second".into()));
        assert_eq!(state.items_view()[0].content, "second");
    }

    #[test]
    fn re_copying_moves_the_item_to_front() {
        let state = AppState::default();
        state.push("a".into());
        state.push("b".into());
        assert!(state.push("a".into()));
        let items = state.items_view();
        assert_eq!(items[0].content, "a");
        // deduped: appears once
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn repeated_copy_of_the_newest_item_is_ignored() {
        let state = AppState::default();
        state.push("a".into());
        assert!(!state.push("a".into()));
        assert_eq!(state.items_view().len(), 1);
    }

    #[test]
    fn history_is_capped() {
        let state = AppState::default();
        for index in 0..(max_items() + 10) {
            state.push(format!("item-{index}"));
        }
        let items = state.items_view();
        assert_eq!(items.len(), max_items());
        assert_eq!(items[0].content, format!("item-{}", max_items() + 9));
    }

    #[test]
    fn step_back_rotates_selection() {
        let state = AppState::default();
        state.push("a".into());
        state.push("b".into());
        state.push("c".into());
        // newest-first: bezel opens on "c" (the front), each step back moves
        // to the next-older item
        assert_eq!(state.selected_item().unwrap().content, "c");
        state.step_back();
        assert_eq!(state.selected_item().unwrap().content, "b");
        state.step_back();
        assert_eq!(state.selected_item().unwrap().content, "a");
        state.step_back(); // wraps
        assert_eq!(state.selected_item().unwrap().content, "c");
    }

    #[test]
    fn clear_empties_history() {
        let state = AppState::default();
        state.push("a".into());
        state.clear();
        assert_eq!(state.selected_item(), None);
        assert_eq!(state.items_view().len(), 0);
    }
}
