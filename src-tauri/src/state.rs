//! Clipboard history state, split into two stores (main + favorites),
//! selected per store. All state is owned here; the frontend is a pure view.
//! Both stores persist to JSON on every mutation.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
const DEFAULT_MAX_ITEMS: usize = 100;
const POLL_INTERVAL: Duration = Duration::from_millis(400);

pub const DEBUG_LOG_FILE: &str = "ripcut-debug.log";

/// Appends to a plain file next to the stores so diagnostics survive even
/// when the log plugin cannot create its directory.
pub fn debug_file_log(app: &AppHandle, message: &str) {
    use std::io::Write;

    if let Ok(dir) = app.path().app_data_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let line = format!(
            "[{}] {}",
            chrono::Local::now().format("%H:%M:%S%.3f"),
            message
        );
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(DEBUG_LOG_FILE))
        {
            let _ = writeln!(file, "{}", line);
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HistoryItem {
    pub content: String,
}

/// Which store the bezel is walking through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Store {
    History,
    Favorites,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoreView {
    pub store: Store,
    pub items: Vec<HistoryItem>,
    pub selection: usize,
}

/// Serializable on-disk model.
#[derive(Serialize, Deserialize, Default)]
struct PersistedStores {
    history: Vec<String>,
    favorites: Vec<String>,
}

struct StoreState {
    items: VecDeque<HistoryItem>,
    selection: usize,
    max_items: usize,
}

impl StoreState {
    fn new(max_items: usize) -> Self {
        Self {
            items: VecDeque::new(),
            selection: 0,
            max_items,
        }
    }

    fn selected(&self) -> Option<HistoryItem> {
        self.items.get(self.selection).cloned()
    }

    fn view(&self) -> (Vec<HistoryItem>, usize) {
        (self.items.iter().cloned().collect(), self.selection)
    }

    fn push(&mut self, content: String) -> bool {
        if self
            .items
            .front()
            .map(|f| f.content == content)
            .unwrap_or(false)
        {
            return false;
        }
        self.reselect_on_move(&content);
        if self.items.len() >= self.max_items {
            self.items.truncate(self.max_items - 1);
        }
        self.items.push_front(HistoryItem { content });
        self.selection = 0;
        true
    }

    /// When a moved item is the selected one, follow it to its new position;
    /// otherwise clamp the selection back into range.
    fn reselect_on_move(&mut self, content: &str) {
        if let Some(found) = self.items.iter().position(|i| i.content == content) {
            self.items.remove(found);
            if found == self.selection {
                self.selection = self.selection.min(self.items.len() - 1);
                if self.selection > 0 && found >= self.selection {
                    // position unchanged relative to front; keep as-is
                }
            } else if found < self.selection {
                self.selection -= 1;
            }
        }
        self.selection = self.selection.min(self.items.len().saturating_sub(1));
    }

    fn step_back(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.selection = (self.selection + 1) % self.items.len();
    }

    fn jump(&mut self, position: usize) {
        if position < self.items.len() {
            self.selection = position;
        }
    }

    /// Remove the selected item; returns it so callers can relocate it.
    fn take_selected(&mut self) -> Option<HistoryItem> {
        let item = self.items.remove(self.selection)?;
        self.selection = self.selection.min(self.items.len().saturating_sub(1));
        Some(item)
    }

    fn prepend_favorite(&mut self, content: String) {
        if let Some(existing) = self.items.iter().position(|i| i.content == content) {
            self.items.remove(existing);
        }
        self.items.truncate(self.max_items - 1);
        self.items.push_front(HistoryItem { content });
        self.selection = 0;
    }
}

pub struct AppState {
    history: Mutex<StoreState>,
    favorites: Mutex<StoreState>,
    active: Mutex<Store>,
    persist_path: Mutex<Option<PathBuf>>,
    save_dir: Mutex<Option<PathBuf>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            history: Mutex::new(StoreState::new(DEFAULT_MAX_ITEMS)),
            favorites: Mutex::new(StoreState::new(DEFAULT_MAX_ITEMS)),
            active: Mutex::new(Store::History),
            persist_path: Mutex::new(None),
            save_dir: Mutex::new(None),
        }
    }
}

impl AppState {
    #[cfg(test)]
    pub fn with_limits(history_limit: usize) -> Self {
        Self {
            history: Mutex::new(StoreState::new(history_limit.max(1))),
            favorites: Mutex::new(StoreState::new(history_limit.max(1))),
            active: Mutex::new(Store::History),
            persist_path: Mutex::new(None),
            save_dir: Mutex::new(None),
        }
    }

    pub fn set_limits(&self, history_limit: usize) {
        let limit = history_limit.max(1);
        self.history.lock().unwrap().max_items = limit;
        self.favorites.lock().unwrap().max_items = limit;
    }

    /// Clear the main history store (favorites stay, like Flycut).
    pub fn clear_history(&self) {
        {
            let mut history = self.history.lock().unwrap();
            history.items.clear();
            history.selection = 0;
        }
        self.persist();
    }

    pub fn set_persist_path(&self, path: PathBuf) {
        *self.persist_path.lock().unwrap() = Some(path);
    }

    pub fn set_save_dir(&self, dir: PathBuf) {
        *self.save_dir.lock().unwrap() = Some(dir);
    }

    fn active(&self) -> Store {
        *self.active.lock().unwrap()
    }

    fn store_of(&self, store: Store) -> StoreGuard<'_> {
        match store {
            Store::History => self.history.lock().unwrap(),
            Store::Favorites => self.favorites.lock().unwrap(),
        }
    }

    fn persist(&self) {
        let path = self.persist_path.lock().unwrap().clone();
        let Some(path) = path else {
            return;
        };
        let data = PersistedStores {
            history: self
                .history
                .lock()
                .unwrap()
                .items
                .iter()
                .map(|i| i.content.clone())
                .collect(),
            favorites: self
                .favorites
                .lock()
                .unwrap()
                .items
                .iter()
                .map(|i| i.content.clone())
                .collect(),
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temp = path.with_extension("tmp");
        if std::fs::write(&temp, serde_json::to_string(&data).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&temp, &path);
        }
    }

    pub fn load_persisted(&self) {
        let path = self.persist_path.lock().unwrap().clone();
        let Some(path) = path else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(data) = serde_json::from_str::<PersistedStores>(&text) else {
            return;
        };
        for content in data.favorites.into_iter().rev() {
            self.favorites
                .lock()
                .unwrap()
                .items
                .push_front(HistoryItem { content });
        }
        for content in data.history.into_iter().rev() {
            self.history
                .lock()
                .unwrap()
                .items
                .push_front(HistoryItem { content });
        }
    }

    pub fn push_history(&self, content: String) -> bool {
        let pushed = self.store_of(Store::History).push(content);
        if pushed {
            self.persist();
        }
        pushed
    }

    pub fn step_back(&self) {
        let active = self.active();
        self.store_of(active).step_back();
        self.persist();
    }

    pub fn jump(&self, position: usize) {
        let active = self.active();
        self.store_of(active).jump(position);
        self.persist();
    }

    /// Toggle which store the bezel walks through; returns the new view.
    pub fn toggle_store(&self) -> StoreView {
        *self.active.lock().unwrap() = self.active().opposite();
        self.view()
    }

    /// Move the selected item of the current store into favorites (front).
    pub fn favorite_selected(&self) -> StoreView {
        let active = self.active();
        let taken = self.store_of(active).take_selected();
        if let Some(item) = taken {
            self.store_of(Store::Favorites).prepend_favorite(item.content);
            self.persist();
        }
        self.view()
    }

    /// Save the selected item to a Desktop clipping file, like Flycut's S key.
    /// Shift+S (delete flag) removes it from its store afterwards.
    pub fn save_selected_to_file(&self, delete_after: bool) -> Option<PathBuf> {
        let active = self.active();
        let content = self.store_of(active).selected()?.content;
        let dir = self.save_dir.lock().unwrap().clone()?;
        let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
        let extension = if content.starts_with("<?xml") {
            "clipping"
        } else {
            "txt"
        };
        let path = dir.join(format!("Clipping {stamp}.{extension}"));
        std::fs::write(&path, &content).ok()?;
        if delete_after {
            self.store_of(active).take_selected();
            self.persist();
        }
        Some(path)
    }

    /// The item to paste: selected item of the active store.
    pub fn selected_item(&self) -> Option<HistoryItem> {
        let active = self.active();
        self.store_of(active).selected()
    }

    pub fn view(&self) -> StoreView {
        let active = self.active();
        let (items, selection) = self.store_of(active).view();
        StoreView {
            store: active,
            items,
            selection,
        }
    }

    #[cfg(test)]
    pub fn view_items_for_test(&self, store: Store) -> Vec<HistoryItem> {
        self.store_of(store).items.iter().cloned().collect()
    }
}

type StoreGuard<'a> = std::sync::MutexGuard<'a, StoreState>;

impl Store {
    fn opposite(self) -> Store {
        match self {
            Store::History => Store::Favorites,
            Store::Favorites => Store::History,
        }
    }
}

/// Current bezel view: active store, items, selection.
#[tauri::command]
pub fn get_view(state: tauri::State<AppState>) -> StoreView {
    state.view()
}

/// Cancel the bezel (Esc).
#[tauri::command]
pub fn cancel_bezel(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

/// Poll the clipboard for new text entries, deduplicating.
pub fn watch_clipboard(app: AppHandle, event_name: &str) {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    log::info!("clipboard watcher online");
    let mut last: Option<String> = None;
    loop {
        match app.clipboard().read_text() {
            Ok(current) => {
                let text = current.trim_end_matches('\n').to_string();
                let changed = last.as_ref() != Some(&text);
                if changed {
                    log::debug!("watcher read: {} bytes", text.len());
                }
                if !text.trim().is_empty() && last.as_ref() != Some(&text) {
                    let state: tauri::State<AppState> = app.state();
                    if state.push_history(text.clone()) {
                        log::info!("captured clip ({} bytes)", text.len());
                        let _ = app.emit(event_name, state.view());
                    }
                }
                last = Some(text);
            }
            Err(error) => {
                log::error!("clipboard read failed: {error}");
            }
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        AppState::with_limits(5)
    }

    #[test]
    fn recent_copies_bubble_to_front() {
        let s = state();
        assert!(s.push_history("first".into()));
        assert!(s.push_history("second".into()));
        let view = s.view();
        assert_eq!(view.items[0].content, "second");
        assert_eq!(view.selection, 0);
    }

    #[test]
    fn re_copying_moves_the_item_to_front_and_dedupes() {
        let s = state();
        s.push_history("a".into());
        s.push_history("b".into());
        assert!(s.push_history("a".into()));
        let view = s.view();
        assert_eq!(view.items[0].content, "a");
        assert_eq!(view.items.len(), 2);
    }

    #[test]
    fn repeated_copy_of_the_newest_item_is_ignored() {
        let s = state();
        s.push_history("a".into());
        assert!(!s.push_history("a".into()));
        assert_eq!(s.view().items.len(), 1);
    }

    #[test]
    fn history_is_capped() {
        let s = state();
        for index in 0..8 {
            s.push_history(format!("item-{index}"));
        }
        let view = s.view();
        assert_eq!(view.items.len(), 5);
        assert_eq!(view.items[0].content, "item-7");
    }

    #[test]
    fn step_back_walks_older_items() {
        let s = state();
        s.push_history("a".into());
        s.push_history("b".into());
        s.push_history("c".into());
        assert_eq!(s.selected_item().unwrap().content, "c");
        s.step_back();
        assert_eq!(s.selected_item().unwrap().content, "b");
        s.step_back();
        assert_eq!(s.selected_item().unwrap().content, "a");
        s.step_back();
        assert_eq!(s.selected_item().unwrap().content, "c");
    }

    #[test]
    fn jump_targets_a_position() {
        let s = state();
        s.push_history("a".into());
        s.push_history("b".into());
        s.push_history("c".into());
        s.jump(2);
        assert_eq!(s.selected_item().unwrap().content, "a");
    }

    #[test]
    fn favorites_stays_separate_from_history() {
        let s = state();
        s.push_history("a".into());
        s.push_history("b".into());
        // newest-first: bezel opens on "b"
        assert_eq!(s.selected_item().unwrap().content, "b");
        // shift+F moves the *displayed* item ("b") to favorites
        let after = s.favorite_selected();
        assert_eq!(after.store, Store::History);
        let names: Vec<&str> = after.items.iter().map(|i| i.content.as_str()).collect();
        assert_eq!(names, vec!["a"]);

        let toggled = s.toggle_store();
        assert_eq!(
            toggled.items.iter().map(|i| i.content.as_str()).collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[test]
    fn store_toggle_and_favorite_flow() {
        let s = state();
        s.push_history("one".into());
        s.push_history("two".into());
        // step back to "one", favorite it (removes from history, adds to favorites)
        s.step_back();
        let after = s.favorite_selected();
        assert_eq!(after.items.len(), 1, "history lost the favorited item");
        assert_eq!(after.items[0].content, "two");

        let toggled = s.toggle_store();
        assert_eq!(toggled.store, Store::Favorites);
        assert_eq!(toggled.items.len(), 1);
        assert_eq!(toggled.items[0].content, "one");
        assert_eq!(s.selected_item().unwrap().content, "one");

        // toggle back to history
        let back = s.toggle_store();
        assert_eq!(back.store, Store::History);
        assert_eq!(back.items[0].content, "two");
    }

    #[test]
    fn persistence_round_trips_both_stores() {
        let dir = std::env::temp_dir().join(format!("ripcut-test-{}", std::process::id()));
        let path = dir.join("stores.json");
        let _ = std::fs::remove_file(&path);

        let s = state();
        s.set_persist_path(path.clone());
        s.push_history("h1".into());
        s.push_history("h2".into());
        s.store_of(Store::Favorites)
            .prepend_favorite("fav1".into());
        s.persist();

        let s2 = state();
        s2.set_persist_path(path.clone());
        s2.load_persisted();
        let restored: Vec<String> = s2
            .view_items_for_test(Store::History)
            .iter()
            .map(|i| i.content.clone())
            .collect();
        assert_eq!(restored, vec!["h2", "h1"]);
        let favs: Vec<String> = s2
            .view_items_for_test(Store::Favorites)
            .iter()
            .map(|i| i.content.clone())
            .collect();
        assert_eq!(favs, vec!["fav1"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_to_file_writes_selected_content() {
        let dir = std::env::temp_dir().join(format!("ripcut-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = state();
        s.set_save_dir(dir.clone());
        s.push_history("clipping body".into());
        let path = s.save_selected_to_file(false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "clipping body");
        // still in history when delete_after is false
        assert_eq!(s.view().items.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
