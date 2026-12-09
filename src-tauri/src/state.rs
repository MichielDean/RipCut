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

/// Debug-file no-op guard: kept for readability in callers.
pub fn debug_file_log_enabled() -> bool {
    true
}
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
    pub searching: bool,
    pub query: String,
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

    fn step_forward(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.selection = (self.selection + self.items.len() - 1) % self.items.len();
    }

    /// Remove an item by content (needed while a search filter is active,
    /// since the visible selection indexes the filtered list).
    /// Move an item to the front (Flycut's "move used clip to top").
    fn bring_to_front(&mut self, content: &str) {
        if self.items.front().map(|i| i.content == content).unwrap_or(false) {
            self.selection = 0;
            return;
        }
        if let Some(found) = self.items.iter().position(|i| i.content == content) {
            let content = self.items.remove(found).unwrap().content;
            self.items.truncate(self.max_items - 1);
            self.items.push_front(HistoryItem { content });
            self.selection = 0;
        }
    }

    fn take_content(&mut self, content: &str) -> Option<HistoryItem> {        let found = self.items.iter().position(|i| i.content == content)?;
        let item = self.items.remove(found)?;
        self.selection = self.selection.min(self.items.len().saturating_sub(1));
        Some(item)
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
    search: Mutex<Search>,
    self_paste: Mutex<SelfPaste>,
    persist_path: Mutex<Option<PathBuf>>,
    save_dir: Mutex<Option<PathBuf>>,
}

struct Search {
    active: bool,
    query: String,
    selection: usize,
}

struct SelfPaste {
    content: Option<String>,
    at: Option<std::time::Instant>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            active: false,
            query: String::new(),
            selection: 0,
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            history: Mutex::new(StoreState::new(DEFAULT_MAX_ITEMS)),
            favorites: Mutex::new(StoreState::new(DEFAULT_MAX_ITEMS)),
            active: Mutex::new(Store::History),
            search: Mutex::new(Search::default()),
            self_paste: Mutex::new(SelfPaste { content: None, at: None }),
            persist_path: Mutex::new(None),
            save_dir: Mutex::new(None),
        }
    }
}

impl AppState {
    pub fn with_limits(history_limit: usize) -> Self {
        Self {
            history: Mutex::new(StoreState::new(history_limit.max(1))),
            favorites: Mutex::new(StoreState::new(history_limit.max(1))),
            active: Mutex::new(Store::History),
            search: Mutex::new(Search::default()),
            self_paste: Mutex::new(SelfPaste { content: None, at: None }),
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

    /// Items of the active store that survive the active query. Selection
    /// indexes into this filtered list while searching.

    /// Flycut-style option: after a paste, move the used clip to the top.
    pub fn promote_pasted(&self) {
        let active = self.active();
        if let Some(item) = self.search_selected_item() {
            self.store_of(active).bring_to_front(&item.content);
            self.persist();
            self.reclamp_selection();
        }
    }

    pub fn mark_self_paste(&self, content: &str) {
        let mut s = self.self_paste.lock().unwrap();
        s.content = Some(content.to_string());
        s.at = Some(std::time::Instant::now());
    }

    /// True when `text` matches a clip this app pasted within the last
    /// 1.5 seconds.
    pub fn is_recent_self_paste(&self, text: &str) -> bool {
        let s = self.self_paste.lock().unwrap();
        matches!(
            (&s.content, &s.at),
            (Some(c), Some(at))
                if *c == text && at.elapsed().as_millis() < 1500
        )
    }

    /// Walk one step back in the active store. While searching, steps through
    /// matches only.
    pub fn step_back(&self) {
        let active = self.active();
        let mut search = self.search.lock().unwrap();
        if search.active {
            let query = search.query.clone();
            drop(search);
            let filtered_len = self.filtered_len(active, &query);
            if filtered_len > 0 {
                let mut search = self.search.lock().unwrap();
                search.selection = (search.selection + 1) % filtered_len;
            }
            return;
        }
        drop(search);
        self.store_of(active).step_back();
        self.persist();
    }

    /// Walk one step forward (the reverse of step_back).
    pub fn step_forward(&self) {
        let active = self.active();
        let search = self.search.lock().unwrap();
        if search.active {
            let query = search.query.clone();
            drop(search);
            let filtered_len = self.filtered_len(active, &query);
            if filtered_len > 0 {
                let mut search = self.search.lock().unwrap();
                search.selection = (search.selection + filtered_len - 1) % filtered_len;
            }
            return;
        }
        drop(search);
        self.store_of(active).step_forward();
        self.persist();
    }

    pub fn jump(&self, position: usize) {
        let active = self.active();
        let search = self.search.lock().unwrap();
        if search.active {
            let query = search.query.clone();
            drop(search);
            let filtered_len = self.filtered_len(active, &query);
            let mut search = self.search.lock().unwrap();
            search.selection = position.min(filtered_len.saturating_sub(1));
            return;
        }
        drop(search);
        self.store_of(active).jump(position);
        self.persist();
    }

    fn filtered_len(&self, active: Store, query: &str) -> usize {
        let store = self.store_of(active);
        let query = query.to_lowercase();
        if query.is_empty() {
            store.items.len()
        } else {
            store
                .items
                .iter()
                .filter(|i| i.content.to_lowercase().contains(&query))
                .count()
        }
    }

    /// Toggle which store the bezel walks through; clears the search, since
    /// matches from the other store would be confusing mid-search.
    pub fn toggle_store(&self) -> StoreView {
        *self.active.lock().unwrap() = self.active().opposite();
        self.search.lock().unwrap().query.clear();
        self.view()
    }

    /// Move the selected item of the current store into favorites (front).
    pub fn favorite_selected(&self) -> StoreView {
        let active = self.active();
        let selected = self.search_selected_item();
        if let Some(item) = selected {
            self.store_of(active).take_content(&item.content);
            self.store_of(Store::Favorites).prepend_favorite(item.content);
            self.persist();
            self.reclamp_selection();
        }
        self.view()
    }

    /// Save the selected item to a Desktop clipping file, like Flycut's S key.
    /// Shift+S (delete flag) removes it from its store afterwards.
    pub fn save_selected_to_file(&self, delete_after: bool) -> Option<PathBuf> {
        let active = self.active();
        let content = self.search_selected_item()?.content;
        let dir = self.save_dir.lock().unwrap().clone()?;
        let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
        let path = dir.join(format!("Clipping {stamp}.txt"));
        std::fs::write(&path, &content).ok()?;
        if delete_after {
            self.store_of(active).take_content(&content);
            self.persist();
            self.reclamp_selection();
        }
        Some(path)
    }

    /// The item to paste: the selected (query-filtered) item of the active store.
    pub fn selected_item(&self) -> Option<HistoryItem> {
        self.search_selected_item()
    }

    /// Exit search mode and reset the query (called after a paste completes).
    pub fn clear_search(&self) {
        let mut search = self.search.lock().unwrap();
        search.active = false;
        search.query.clear();
        search.selection = 0;
    }

    /// Tab toggles search mode.
    pub fn toggle_search(&self) -> StoreView {
        let mut search = self.search.lock().unwrap();
        search.active = !search.active;
        search.query.clear();
        search.selection = 0;
        drop(search);
        self.view()
    }

    pub fn push_search_char(&self, ch: char) -> StoreView {
        self.search.lock().unwrap().query.push(ch);
        self.search.lock().unwrap().selection = 0;
        self.view()
    }

    pub fn pop_search_char(&self) -> StoreView {
        self.search.lock().unwrap().query.pop();
        self.search.lock().unwrap().selection = 0;
        self.view()
    }

    /// The currently selected item, honoring the search query.
    pub(crate) fn search_selected_item(&self) -> Option<HistoryItem> {
        let active = self.active();
        let mut search = self.search.lock().unwrap();
        let store = self.store_of(active);
        let all: Vec<HistoryItem> = store.items.iter().cloned().collect();
        let q = if search.active {
            search.query.to_lowercase()
        } else {
            String::new()
        };
        let filtered: Vec<&HistoryItem> = all
            .iter()
            .filter(|i| q.is_empty() || i.content.to_lowercase().contains(&q))
            .collect();
        let selection = if search.active {
            search.selection
        } else {
            store.selection
        };
        let selection = selection.min(filtered.len().saturating_sub(1));
        filtered.into_iter().nth(selection).cloned()
    }

    fn reclamp_selection(&self) {
        let active = self.active();
        let mut search = self.search.lock().unwrap();
        if search.active {
            let query = search.query.clone();
            drop(search);
            let filtered_len = self.filtered_len(active, &query);
            let mut search = self.search.lock().unwrap();
            search.selection = search.selection.min(filtered_len.saturating_sub(1));
        }
    }

    pub fn view(&self) -> StoreView {
        let active = self.active();
        let mut search = self.search.lock().unwrap();
        let store = self.store_of(active);
        let all: Vec<HistoryItem> = store.items.iter().cloned().collect();
        let q = if search.active {
            search.query.to_lowercase()
        } else {
            String::new()
        };
        let items: Vec<HistoryItem> = all
            .iter()
            .filter(|i| q.is_empty() || i.content.to_lowercase().contains(&q))
            .cloned()
            .collect();
        let selection = if search.active {
            search.selection.min(items.len().saturating_sub(1))
        } else {
            store.selection.min(items.len().saturating_sub(1))
        };
        StoreView {
            store: active,
            items,
            selection,
            searching: search.active,
            query: search.query.clone(),
        }
    }

    pub fn view_items_of(&self, store: Store) -> Vec<HistoryItem> {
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

// ── Flycut-style focused bezel: the WEBVIEW owns bezel keys while focused ──
// The frontend dispatches these on keydown; each mirrors the worker-tap
// behavior so mac and windows keep one shared store implementation.

#[tauri::command]
pub fn bezel_step(app: AppHandle, direction: String) {
    let state: tauri::State<AppState> = app.state();
    if direction == "forward" {
        state.step_forward();
    } else {
        state.step_back();
    }
    crate::emit_view(&app, &state);
}

#[tauri::command]
pub fn bezel_jump(app: AppHandle, digit: usize) {
    let state: tauri::State<AppState> = app.state();
    state.jump(digit);
    crate::emit_view(&app, &state);
}

#[tauri::command]
pub fn bezel_search_toggle(app: AppHandle) {
    let state: tauri::State<AppState> = app.state();
    let _ = state.toggle_search();
    crate::emit_view(&app, &state);
}

#[tauri::command]
pub fn bezel_search_char(app: AppHandle, ch: String) {
    let state: tauri::State<AppState> = app.state();
    if let Some(c) = ch.chars().next() {
        let _ = state.push_search_char(c);
    }
    crate::emit_view(&app, &state);
}

#[tauri::command]
pub fn bezel_search_back(app: AppHandle) {
    let state: tauri::State<AppState> = app.state();
    let _ = state.pop_search_char();
    crate::emit_view(&app, &state);
}

/// Enter in the focused bezel: paste through the shared bridge (clipboard
/// write + paste simulation + hide). Identical to the chord-release path.
#[tauri::command]
pub fn paste_selected(paste: tauri::State<crate::PasteTx>) {
    if let Some(tx) = paste.0.lock().unwrap().as_ref() {
        let _ = tx.send(());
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
                let text = current.trim().to_string();
                let changed = last.as_ref() != Some(&text);
                if changed {
                    log::debug!("watcher read: {} bytes", text.len());
                    // Self-capture guard: skip clips this app itself just
                    // pasted, so our own paste doesn't pollute the history
                    // (or collide with tools like dictation that also use
                    // the clipboard).
                    let state: tauri::State<AppState> = app.state();
                    if !state.is_recent_self_paste(&text) && !text.trim().is_empty() {
                        if state.push_history(text.clone()) {
                            log::info!("captured clip ({} bytes)", text.len());
                            let _ = app.emit(event_name, state.view());
                        }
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
            .view_items_of(Store::History)
            .iter()
            .map(|i| i.content.clone())
            .collect();
        assert_eq!(restored, vec!["h2", "h1"]);
        let favs: Vec<String> = s2
            .view_items_of(Store::Favorites)
            .iter()
            .map(|i| i.content.clone())
            .collect();
        assert_eq!(favs, vec!["fav1"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_filters_matches_and_backspace_edits() {
        let s = state();
        s.push_history("alpha".into());
        s.push_history("beta".into());
        s.push_history("alphabet".into());

        // Tab enters search mode
        let _ = s.toggle_search();
        assert_eq!(s.view().searching, true);

        // typing "alp" narrows to alpha + alphabet
        s.push_search_char('a');
        s.push_search_char('l');
        s.push_search_char('p');
        let view = s.view();
        let names: Vec<&str> = view.items.iter().map(|i| i.content.as_str()).collect();
        assert_eq!(names, vec!["alphabet", "alpha"]);
        assert_eq!(view.selection, 0);

        // step walks within matches only
        s.step_back();
        assert_eq!(s.selected_item().unwrap().content, "alpha");

        // backspace edits the query: "al" keeps same matches
        s.pop_search_char();
        assert_eq!(s.view().query, "al");

        // exit search: full list again
        let _ = s.toggle_search();
        assert_eq!(s.view().searching, false);
        assert_eq!(s.view().items.len(), 3);
    }

    #[test]
    fn paste_clears_search_query() {
        let s = state();
        s.push_history("apple".into());
        s.push_history("banana".into());
        let _ = s.toggle_search();
        s.push_search_char('b');
        assert_eq!(s.search_selected_item().unwrap().content, "banana");
        s.clear_search();
        assert_eq!(s.view().searching, false);
        assert_eq!(s.view().items.len(), 2);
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
