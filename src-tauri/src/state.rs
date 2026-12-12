//! Clipboard history state, split into two stores (main + favorites),
//! selected per store. All state is owned here; the frontend is a pure view.
//! Both stores persist to JSON on every mutation.

use std::collections::HashSet;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
const DEFAULT_MAX_ITEMS: usize = 100;
const POLL_INTERVAL: Duration = Duration::from_millis(400);

pub const DEBUG_LOG_FILE: &str = "ripcut-debug.log";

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

/// Content kind. Text is unchanged behavior; images are PNG-serialized to
/// disk (`<images_dir>/<hash>.png`) and referenced by hash, so the JSON
/// store stays small and memory never holds big blobs.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ItemKind {
    Text,
    Image {
        file: String,
        width: u32,
        height: u32,
    },
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HistoryItem {
    /// Stable identity string: the text itself, or the image content hash.
    /// All store logic (dedupe, move-to-front, favorites) keys on this.
    pub content: String,
    pub kind: ItemKind,
    /// Absolute PNG path for image items (frontend display only; not
    /// persisted — the store references images by hash).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl HistoryItem {
    pub fn text(content: String) -> Self {
        Self {
            content,
            kind: ItemKind::Text,
            path: None,
        }
    }

    pub fn is_text(&self) -> bool {
        matches!(self.kind, ItemKind::Text)
    }
}

/// FNV-1a (64-bit) of the raw RGB(A) bytes: the image content key. Cheap,
/// dependency-free, stable across runs.
fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// On-disk persisted form. Legacy stores.json files hold plain strings
/// (text) — the untagged enum keeps those readable unchanged.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PersistedItem {
    Image {
        image: String,
        width: u32,
        height: u32,
    },
    Text(String),
}

impl From<&HistoryItem> for PersistedItem {
    fn from(item: &HistoryItem) -> Self {
        match &item.kind {
            ItemKind::Text => PersistedItem::Text(item.content.clone()),
            ItemKind::Image { width, height, .. } => PersistedItem::Image {
                image: item.content.clone(),
                width: *width,
                height: *height,
            },
        }
    }
}

impl From<PersistedItem> for HistoryItem {
    fn from(item: PersistedItem) -> Self {
        match item {
            PersistedItem::Image {
                image,
                width,
                height,
            } => Self {
                content: image.clone(),
                kind: ItemKind::Image {
                    file: format!("{image}.png"),
                    width,
                    height,
                },
                path: None,
            },
            PersistedItem::Text(content) => HistoryItem::text(content),
        }
    }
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
    history: Vec<PersistedItem>,
    favorites: Vec<PersistedItem>,
}

struct StoreState {
    items: VecDeque<HistoryItem>,
    selection: usize,
    max_items: usize,
}

impl StoreState {
    /// Truncate to `max`, returning image files of the dropped items.
    fn truncate_and_evicted(items: &mut VecDeque<HistoryItem>, max: usize) -> Vec<String> {
        let mut evicted = Vec::new();
        while items.len() > max {
            if let Some(item) = items.pop_back() {
                if let ItemKind::Image { file, .. } = item.kind {
                    evicted.push(file);
                }
            }
        }
        evicted
    }

    fn new(max_items: usize) -> Self {
        Self {
            items: VecDeque::new(),
            selection: 0,
            max_items,
        }
    }

    fn push(&mut self, item: HistoryItem) -> (bool, Vec<String>) {
        if self
            .items
            .front()
            .map(|f| f.content == item.content)
            .unwrap_or(false)
        {
            return (false, Vec::new());
        }
        self.reselect_on_move(&item.content);
        let mut evicted = Vec::new();
        if self.items.len() >= self.max_items {
            evicted = Self::truncate_and_evicted(&mut self.items, self.max_items - 1);
        }
        self.items.push_front(item);
        self.selection = 0;
        (true, evicted)
    }

    /// When a moved item is the selected one, follow it to its new position;
    /// otherwise clamp the selection back into range.
    fn reselect_on_move(&mut self, content: &str) {
        if let Some(found) = self.items.iter().position(|i| i.content == content) {
            self.items.remove(found);
            if found == self.selection {
                self.selection = self.selection.min(self.items.len() - 1);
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
    fn bring_to_front(&mut self, content: &str) -> Vec<String> {
        if self
            .items
            .front()
            .map(|i| i.content == content)
            .unwrap_or(false)
        {
            self.selection = 0;
            return Vec::new();
        }
        if let Some(found) = self.items.iter().position(|i| i.content == content) {
            let moved = self.items.remove(found).unwrap();
            let evicted = Self::truncate_and_evicted(&mut self.items, self.max_items - 1);
            self.items.push_front(moved);
            self.selection = 0;
            return evicted;
        }
        Vec::new()
    }

    fn take_content(&mut self, content: &str) -> Option<HistoryItem> {
        let found = self.items.iter().position(|i| i.content == content)?;
        let item = self.items.remove(found)?;
        self.selection = self.selection.min(self.items.len().saturating_sub(1));
        Some(item)
    }

    fn jump(&mut self, position: usize) {
        if position < self.items.len() {
            self.selection = position;
        }
    }

    fn prepend_favorite(&mut self, item: HistoryItem) -> Vec<String> {
        let mut evicted = Vec::new();
        if let Some(existing) = self.items.iter().position(|i| i.content == item.content) {
            self.items.remove(existing);
        }
        evicted.extend(Self::truncate_and_evicted(
            &mut self.items,
            self.max_items - 1,
        ));
        self.items.push_front(item);
        self.selection = 0;
        evicted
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
    images_dir: Mutex<Option<PathBuf>>,
}

#[derive(Default)]
struct Search {
    active: bool,
    query: String,
    selection: usize,
}

struct SelfPaste {
    content: Option<String>,
    at: Option<std::time::Instant>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::with_limits(DEFAULT_MAX_ITEMS)
    }
}

impl AppState {
    pub fn with_limits(history_limit: usize) -> Self {
        Self {
            history: Mutex::new(StoreState::new(history_limit.max(1))),
            favorites: Mutex::new(StoreState::new(history_limit.max(1))),
            active: Mutex::new(Store::History),
            search: Mutex::new(Search::default()),
            self_paste: Mutex::new(SelfPaste {
                content: None,
                at: None,
            }),
            persist_path: Mutex::new(None),
            save_dir: Mutex::new(None),
            images_dir: Mutex::new(None),
        }
    }

    pub fn set_limits(&self, history_limit: usize) {
        let limit = history_limit.max(1);
        self.history.lock().unwrap().max_items = limit;
        self.favorites.lock().unwrap().max_items = limit;
    }

    /// Clear the main history store (favorites stay, like Flycut). Image
    /// files whose only references lived in history are released on disk.
    pub fn clear_history(&self) {
        let mut evicted = Vec::new();
        {
            let mut history = self.history.lock().unwrap();
            history.items.iter().for_each(|i| {
                if let ItemKind::Image { file, .. } = &i.kind {
                    evicted.push(file.clone());
                }
            });
            history.items.clear();
            history.selection = 0;
        }
        self.delete_unreferenced_images(evicted);
        self.persist();
    }

    pub fn set_persist_path(&self, path: PathBuf) {
        *self.persist_path.lock().unwrap() = Some(path);
    }

    pub fn set_save_dir(&self, dir: PathBuf) {
        *self.save_dir.lock().unwrap() = Some(dir);
    }

    /// Directory holding captured PNGs (app data "images"). Set once at setup.
    pub fn set_images_dir(&self, dir: PathBuf) {
        *self.images_dir.lock().unwrap() = Some(dir);
    }

    /// Directory holding the `<hash>.png` file for an image kind.
    pub fn image_path(&self, file: &str) -> Option<PathBuf> {
        self.images_dir
            .lock()
            .unwrap()
            .clone()
            .map(|dir| dir.join(file))
    }

    /// Serialize raw RGBA bytes to `<images_dir>/<hash>.png` and return the
    /// history item to capture. Idempotent: identical pixels reuse the file
    /// (hash-addressed on disk), so re-copying an image reuses its entry.
    pub fn capture_image(&self, rgba: Vec<u8>, width: u32, height: u32) -> Option<HistoryItem> {
        if rgba.is_empty() || width == 0 || height == 0 {
            return None;
        }
        let sig = fnv1a_hex(&rgba);
        let file = format!("{sig}.png");
        let dir = self.images_dir.lock().unwrap().clone()?;
        if let Some(path) = self.image_path(&file) {
            if !path.exists() {
                let encoded = {
                    let img = image::RgbaImage::from_raw(width, height, rgba.clone())?;
                    let mut bytes = Vec::new();
                    image::DynamicImage::ImageRgba8(img)
                        .write_to(
                            &mut std::io::Cursor::new(&mut bytes),
                            image::ImageFormat::Png,
                        )
                        .ok()?;
                    bytes
                };
                std::fs::create_dir_all(&dir).ok()?;
                let temp = dir.join(format!("{sig}.part"));
                std::fs::write(&temp, encoded).ok()?;
                std::fs::rename(&temp, &path).ok()?;
            }
        }
        Some(HistoryItem {
            content: sig,
            kind: ItemKind::Image {
                file: file.clone(),
                width,
                height,
            },
            path: Some(dir.join(file).to_string_lossy().into_owned()),
        })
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
                .map(PersistedItem::from)
                .collect(),
            favorites: self
                .favorites
                .lock()
                .unwrap()
                .items
                .iter()
                .map(PersistedItem::from)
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
        for persisted in data.favorites.into_iter().rev() {
            self.favorites
                .lock()
                .unwrap()
                .items
                .push_front(self.hydrate_image_path(HistoryItem::from(persisted)));
        }
        for persisted in data.history.into_iter().rev() {
            self.history
                .lock()
                .unwrap()
                .items
                .push_front(self.hydrate_image_path(HistoryItem::from(persisted)));
        }
        self.prune_images();
    }
    /// Delete image files that no store references anymore. Candidates come
    /// from eviction/removal sites; files still referenced by history or
    /// favorites (favorites, or re-copied content) are always kept.
    fn delete_unreferenced_images(&self, candidates: Vec<String>) {
        if candidates.is_empty() {
            return;
        }
        let referenced: HashSet<String> = self
            .history
            .lock()
            .unwrap()
            .items
            .iter()
            .chain(self.favorites.lock().unwrap().items.iter())
            .filter_map(|i| match &i.kind {
                ItemKind::Image { file, .. } => Some(file.clone()),
                ItemKind::Text => None,
            })
            .collect();
        for file in candidates {
            if !referenced.contains(&file) {
                if let Some(path) = self.image_path(&file) {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }

    /// At startup, remove PNG (and leftover `.part`) files that no store
    /// references — e.g. images whose entries were lost, or interrupted
    /// captures. Content-hash addressing means a file is deleted only when
    /// neither history nor favorites references it.
    fn prune_images(&self) {
        let referenced: HashSet<String> = self
            .history
            .lock()
            .unwrap()
            .items
            .iter()
            .chain(self.favorites.lock().unwrap().items.iter())
            .filter_map(|i| match &i.kind {
                ItemKind::Image { file, .. } => Some(file.clone()),
                ItemKind::Text => None,
            })
            .collect();
        let Some(dir) = self.images_dir.lock().unwrap().clone() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".png") {
                if !referenced.contains(&name) {
                    let _ = std::fs::remove_file(entry.path());
                }
                continue;
            }
            // leftover `.part` from an interrupted write: prune when its
            // finalized name is not referenced either
            if name.ends_with(".part") {
                let stem = name.trim_end_matches(".part").to_string();
                if !referenced
                    .iter()
                    .any(|r| r.trim_end_matches(".png") == stem)
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    /// Attach the absolute PNG path to an image item once images_dir is known.
    fn hydrate_image_path(&self, mut item: HistoryItem) -> HistoryItem {
        if let ItemKind::Image { file, .. } = &item.kind {
            item.path = self
                .image_path(file)
                .map(|p| p.to_string_lossy().into_owned());
        }
        item
    }

    pub fn push_history(&self, content: String) -> bool {
        self.push_item(HistoryItem::text(content))
    }

    /// Capture a new item (text or image) into the history store.
    pub fn push_item(&self, item: HistoryItem) -> bool {
        let (pushed, evicted) = self.store_of(Store::History).push(item);
        if pushed {
            self.delete_unreferenced_images(evicted);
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
            let evicted = self.store_of(active).bring_to_front(&item.content);
            self.delete_unreferenced_images(evicted);
            self.persist();
            self.reclamp_selection();
        }
    }

    pub fn mark_self_paste(&self, content: &str) {
        let mut s = self.self_paste.lock().unwrap();
        s.content = Some(content.to_string());
        s.at = Some(std::time::Instant::now());
    }

    /// True when `signature` (clipboard text, or an image's pixel hash)
    /// matches a clip this app pasted within the last 1.5 seconds.
    pub fn is_recent_self_paste(&self, signature: &str) -> bool {
        let s = self.self_paste.lock().unwrap();
        matches!(
            (&s.content, &s.at),
            (Some(c), Some(at))
                if *c == signature && at.elapsed().as_millis() < 1500
        )
    }

    /// Walk one step back in the active store. While searching, steps through
    /// matches only.
    pub fn step_back(&self) {
        let active = self.active();
        if self.is_searching() {
            self.search_step(1);
            return;
        }
        self.store_of(active).step_back();
        self.persist();
    }

    /// Walk one step forward (the reverse of step_back).
    pub fn step_forward(&self) {
        let active = self.active();
        if self.is_searching() {
            self.search_step(-1);
            return;
        }
        self.store_of(active).step_forward();
        self.persist();
    }

    pub fn jump(&self, position: usize) {
        let active = self.active();
        if self.is_searching() {
            self.search_clamp(position);
            return;
        }
        self.store_of(active).jump(position);
        self.persist();
    }

    fn is_searching(&self) -> bool {
        self.search.lock().unwrap().active
    }

    /// Move the search selection by one within the filtered matches,
    /// wrapping (positive step reads older matches, like the bezel walk).
    fn search_step(&self, delta: isize) {
        let len = self.view().items.len();
        if len == 0 {
            return;
        }
        let mut search = self.search.lock().unwrap();
        search.selection = (search.selection as isize + delta).rem_euclid(len as isize) as usize;
    }

    /// Set the search selection, clamped into the filtered matches.
    fn search_clamp(&self, position: usize) {
        let len = self.view().items.len();
        self.search.lock().unwrap().selection = position.min(len.saturating_sub(1));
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
            let evicted = self.store_of(Store::Favorites).prepend_favorite(item);
            self.delete_unreferenced_images(evicted);
            self.persist();
            self.reclamp_selection();
        }
        self.view()
    }

    /// Save the selected item to a Desktop clipping file, like Flycut's S key.
    /// Shift+S (delete flag) removes it from its store afterwards.
    /// Text clips become .txt; image clips are copied as .png.
    pub fn save_selected_to_file(&self, delete_after: bool) -> Option<PathBuf> {
        let active = self.active();
        let item = self.search_selected_item()?;
        let dir = self.save_dir.lock().unwrap().clone()?;
        let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
        let path = match &item.kind {
            ItemKind::Text => {
                let path = dir.join(format!("Clipping {stamp}.txt"));
                std::fs::write(&path, &item.content).ok()?;
                Some(path)
            }
            ItemKind::Image { file, .. } => {
                let source = self.image_path(file)?;
                let path = dir.join(format!("Clipping {stamp}.png"));
                std::fs::copy(&source, &path).ok()?;
                Some(path)
            }
        };
        if delete_after {
            self.store_of(active).take_content(&item.content);
            let file = match &item.kind {
                ItemKind::Image { file, .. } => Some(file.clone()),
                ItemKind::Text => None,
            };
            self.delete_unreferenced_images(file.into_iter().collect());
            self.persist();
            self.reclamp_selection();
        }
        path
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
        let mut search = self.search.lock().unwrap();
        search.query.push(ch);
        search.selection = 0;
        drop(search);
        self.view()
    }

    pub fn pop_search_char(&self) -> StoreView {
        let mut search = self.search.lock().unwrap();
        search.query.pop();
        search.selection = 0;
        drop(search);
        self.view()
    }

    /// The currently selected item, honoring the search query.
    pub(crate) fn search_selected_item(&self) -> Option<HistoryItem> {
        let view = self.view();
        view.items.into_iter().nth(view.selection)
    }

    fn reclamp_selection(&self) {
        if self.is_searching() {
            let selection = self.search.lock().unwrap().selection;
            self.search_clamp(selection);
        }
    }

    /// Whether a lowercase query matches an item. Non-empty queries match
    /// text only; an empty query passes every item, images included.
    fn text_matches(item: &HistoryItem, lowercase_query: &str) -> bool {
        item.is_text() && item.content.to_lowercase().contains(lowercase_query)
    }

    pub fn view(&self) -> StoreView {
        self.view_for(self.active())
    }

    fn view_for(&self, active: Store) -> StoreView {
        let search = self.search.lock().unwrap();
        let store = self.store_of(active);
        if search.active {
            let q = search.query.to_lowercase();
            let items: Vec<HistoryItem> = store
                .items
                .iter()
                .filter(|i| q.is_empty() || Self::text_matches(i, &q))
                .cloned()
                .collect();
            let selection = search.selection.min(items.len().saturating_sub(1));
            return StoreView {
                store: active,
                items,
                selection,
                searching: true,
                query: search.query.clone(),
            };
        }
        let items: Vec<HistoryItem> = store.items.iter().cloned().collect();
        let selection = store.selection.min(items.len().saturating_sub(1));
        StoreView {
            store: active,
            items,
            selection,
            searching: false,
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
pub fn paste_selected(
    _app: AppHandle,
    paste: tauri::State<crate::PasteTx>,
    router: tauri::State<crate::RouterCell>,
) {
    // Paste seam: disarm the router core so this entry point inherits the
    // exactly-one-paste rule (ADR 0001) — required if a key stream ever
    // lands on mac/linux, where a stale arm would otherwise paste again.
    router.0.lock().unwrap_or_else(|e| e.into_inner()).disarm();
    if let Some(tx) = paste.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(());
    }
}

/// macOS pasteboard privacy gate (macOS 15.4+): the system gates
/// programmatic general-pasteboard reads behind a per-app access behavior
/// (System Settings → Privacy & Security → Paste from Other Apps). The
/// first programmatic read under the gate triggers the system consent
/// alert; reads fail until the user allows access. Raw integer meanings
/// per AppKit's `NSPasteboardAccessBehavior`: 0 default (behaves like ask
/// on the general pasteboard), 1 ask, 2 always allow, 3 always deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum PasteboardAccess {
    /// Programmatic reads succeed without notification (always allow, or
    /// a pre-15.4 macOS with no gate).
    Granted,
    /// The gate will show the consent alert on the next programmatic read;
    /// reads fail until the user allows access, then capture resumes.
    Ask,
    /// The user denied programmatic access in System Settings: every read
    /// fails, so capture degrades to idle until access is re-enabled.
    Denied,
}

#[allow(dead_code)]
pub(crate) fn pasteboard_access_from_behavior(raw: i64) -> PasteboardAccess {
    match raw {
        2 => PasteboardAccess::Granted,
        3 => PasteboardAccess::Denied,
        _ => PasteboardAccess::Ask,
    }
}

/// Current gate state of the general pasteboard. Probes for the
/// `accessBehavior` selector first: it exists only on macOS 15.4+, and
/// messaging a missing selector would raise on older systems.
#[cfg(target_os = "macos")]
pub(crate) fn pasteboard_access() -> PasteboardAccess {
    use objc2::runtime::NSObjectProtocol;
    use objc2::sel;
    use objc2_app_kit::NSPasteboard;

    let pasteboard = NSPasteboard::generalPasteboard();
    if !pasteboard.respondsToSelector(sel!(accessBehavior)) {
        return PasteboardAccess::Granted;
    }
    pasteboard_access_from_behavior(pasteboard.accessBehavior().0 as i64)
}

/// Record the gate state across watcher cycles, logging each transition
/// once, and report whether raw pasteboard read attempts should run under
/// the current behavior. The consent alert itself is triggered by the
/// watcher's ordinary first read while the behavior is ask/default —
/// there is no separate request-access API (Apple: FB17587626) — so
/// logging here is what the user-visible flow ties to: macOS shows the
/// alert once at launch, and capture resumes if the user allows it.
#[cfg(target_os = "macos")]
pub(crate) fn gate_note(gate: &mut Option<PasteboardAccess>) -> bool {
    let access = pasteboard_access();
    if *gate != Some(access) {
        *gate = Some(access);
        match access {
            PasteboardAccess::Granted => log::info!("pasteboard access granted"),
            PasteboardAccess::Ask => log::info!(
                "pasteboard privacy gate active: macOS will ask to allow clipboard access on the next capture; capture resumes if the user allows it"
            ),
            PasteboardAccess::Denied => log::warn!(
                "pasteboard access denied: System Settings → Privacy & Security → Paste from Other Apps; clipboard capture paused until access is granted"
            ),
        }
    }
    !matches!(access, PasteboardAccess::Denied)
}

/// Raw macOS pasteboard image flavors: arboard reads only public.tiff;
/// GUI launch sessions can come up empty there while the server still
/// serves public.png or the legacy NeXT TIFF flavor. Returns
/// (width, height, rgba) decoded from the first readable flavor.
#[cfg(target_os = "macos")]
fn pasteboard_image_raw() -> Option<(u32, u32, Vec<u8>)> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeTIFF};
    use objc2_foundation::NSString;
    use std::io::Cursor;

    let pasteboard = NSPasteboard::generalPasteboard();
    for data_type in [
        unsafe { NSPasteboardTypeTIFF },
        unsafe { NSPasteboardTypePNG },
        &NSString::from_str("NeXT TIFF v4.0 pasteboard type"),
    ] {
        let Some(data) = pasteboard.dataForType(data_type) else {
            continue;
        };
        let bytes = data.to_vec();
        let Ok(reader) = image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format() else {
            continue;
        };
        let Ok(decoded) = reader.decode() else {
            continue;
        };
        let rgba = decoded.into_rgba8();
        return Some((rgba.width(), rgba.height(), rgba.into_raw()));
    }
    None
}

/// Poll the clipboard for new text and image entries, deduplicating by
/// content (text by itself, images by their pixel hash). Self-capture of
/// this app's own pastes is skipped for both kinds.
pub fn watch_clipboard(app: AppHandle, event_name: &str) {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    log::info!("clipboard watcher online");
    let mut last: Option<String> = None;
    // Pasteboard privacy-gate state (macOS): None until the first probe.
    #[cfg(target_os = "macos")]
    let mut gate: Option<PasteboardAccess> = None;
    // Probe once at startup so the gate state is visible in the log
    // before the first capture cycle decides whether to attempt reads.
    #[cfg(target_os = "macos")]
    {
        let _ = gate_note(&mut gate);
    }
    loop {
        match app.clipboard().read_text() {
            Ok(current) => {
                let text = current.trim().to_string();
                let changed = last.as_ref() != Some(&text);
                if changed {
                    log::debug!("watcher read: {} bytes", text.len());
                    let state: tauri::State<AppState> = app.state();
                    if !state.is_recent_self_paste(&text)
                        && !text.trim().is_empty()
                        && state.push_history(text.clone())
                    {
                        log::info!("captured clip ({} bytes)", text.len());
                        let _ = app.emit(event_name, state.view());
                    }
                }
                last = Some(text);
            }
            Err(text_error) => {
                // macOS privacy gate: a denied behavior fails both reads,
                // so the gate decides whether image attempts are worth it.
                #[cfg(target_os = "macos")]
                let attempt_image = gate_note(&mut gate);
                match app.clipboard().read_image() {
                    Ok(image) => {
                        let (width, height) = (image.width(), image.height());
                        let rgba = image.rgba().to_vec();
                        let sig = fnv1a_hex(&rgba);
                        last = Some(sig.clone());
                        let state: tauri::State<AppState> = app.state();
                        if rgba.is_empty() || state.is_recent_self_paste(&sig) {
                            continue;
                        }
                        if let Some(item) = state.capture_image(rgba, width, height) {
                            if state.push_item(item) {
                                log::info!("captured image ({width}x{height})");
                                let _ = app.emit(event_name, state.view());
                            }
                        } else {
                            log::error!("image capture failed ({width}x{height})");
                        }
                    }
                    Err(image_error) => {
                        // arboard looks up a single flavor (public.tiff).
                        // GUI launch sessions can serve images under other
                        // flavors (public.png, legacy NeXT TIFF) while the
                        // arboard lookup comes up empty — fall back to a
                        // raw pasteboard read across all of them.
                        #[cfg(target_os = "macos")]
                        if let Some((width, height, rgba)) = pasteboard_image_raw() {
                            let sig = fnv1a_hex(&rgba);
                            last = Some(sig.clone());
                            let state: tauri::State<AppState> = app.state();
                            if rgba.is_empty() || state.is_recent_self_paste(&sig) {
                                continue;
                            }
                            if let Some(item) = state.capture_image(rgba, width, height) {
                                if state.push_item(item) {
                                    log::info!("captured image ({width}x{height})");
                                    let _ = app.emit(event_name, state.view());
                                }
                            } else {
                                log::error!("image capture failed ({width}x{height})");
                            }
                            continue;
                        }
                        #[cfg(target_os = "macos")]
                        if !attempt_image {
                            log::debug!("pasteboard reads denied by the macOS privacy gate; watching for the user to grant access");
                            continue;
                        }
                        log::error!(
                            "clipboard read failed: text {text_error}; image {image_error}"
                        );
                    }
                }
            }
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasteboard_privacy_behaviors_map_to_gate_states() {
        // NSPasteboardAccessBehavior: 0 default, 1 ask, 2 always allow, 3 always deny.
        assert_eq!(
            pasteboard_access_from_behavior(2),
            PasteboardAccess::Granted
        );
        assert_eq!(pasteboard_access_from_behavior(3), PasteboardAccess::Denied);
        // Default acts as ask on the general pasteboard; ask is ask.
        assert_eq!(pasteboard_access_from_behavior(0), PasteboardAccess::Ask);
        assert_eq!(pasteboard_access_from_behavior(1), PasteboardAccess::Ask);
    }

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
            toggled
                .items
                .iter()
                .map(|i| i.content.as_str())
                .collect::<Vec<_>>(),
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
            .prepend_favorite(HistoryItem::text("fav1".into()));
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
        assert!(s.view().searching);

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
        assert!(!s.view().searching);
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
        assert!(!s.view().searching);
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

    fn fake_rgba() -> Vec<u8> {
        // A simple 2x2 RGBA pattern (four distinct colors).
        vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
        ]
    }

    #[test]
    fn capture_image_writes_png_and_round_trips_identity() {
        let dir = std::env::temp_dir().join(format!("ripcut-img-{}", std::process::id()));
        let s = state();
        s.set_images_dir(dir.clone());

        let item = s.capture_image(fake_rgba(), 2, 2).unwrap();
        let (file, width, height) = match &item.kind {
            ItemKind::Image {
                file,
                width,
                height,
            } => (file.clone(), *width, *height),
            other => panic!("expected image kind, got {other:?}"),
        };
        // hash addressed on disk
        assert_eq!(file, format!("{}.png", item.content));
        let path = dir.join(&file);
        assert!(path.exists(), "png written to disk");
        // the recorded path is absolute for frontend display
        assert!(item
            .path
            .as_ref()
            .unwrap()
            .starts_with(dir.to_string_lossy().as_ref()));

        // decoded size matches capture
        let decoded = image::open(&path).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (width, height));

        // identical pixels: same hash, same entry (deduped via content)
        let again = s.capture_image(fake_rgba(), 2, 2).unwrap();
        assert_eq!(again.content, item.content);

        // empty pixels refused
        assert!(s.capture_image(Vec::new(), 0, 0).is_none());

        // image items land in history like text
        assert!(s.push_item(item));
        assert!(!s.view_items_of(Store::History).is_empty());
        assert!(s.selected_item().unwrap().path.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_items_persist_via_hash_references() {
        let dir = std::env::temp_dir().join(format!("ripcut-imgp-{}", std::process::id()));
        let images = dir.join("images");
        std::fs::create_dir_all(&images).unwrap();
        let path = dir.join("stores.json");

        let s = state();
        s.set_images_dir(images.clone());
        s.set_persist_path(path.clone());
        let item = s.capture_image(fake_rgba(), 2, 2).unwrap();
        s.push_item(HistoryItem::text("before".into()));
        s.push_item(item);
        s.persist();

        let s2 = state();
        s2.set_images_dir(images.clone());
        s2.set_persist_path(path.clone());
        s2.load_persisted();
        let items = s2.view_items_of(Store::History);
        assert_eq!(items.len(), 2);

        // text entries stay text; legacy JSON strings load unchanged
        match &items[1].kind {
            ItemKind::Text => {}
            other => panic!("text round trip changed kind: {other:?}"),
        }
        match &items[0].kind {
            ItemKind::Image { width, height, .. } => {
                assert_eq!((*width, *height), (2, 2));
            }
            other => panic!("image kind lost in persistence: {other:?}"),
        }
        // absolute path rehydrated for display, png still on disk
        let restored_path = items[0].path.clone().unwrap();
        assert!(std::path::Path::new(&restored_path).exists());

        // a legacy plain-string stores.json still loads as text
        let legacy = dir.join("legacy.json");
        std::fs::write(&legacy, r#"{"history":["old text"],"favorites":[]}"#).unwrap();
        let s3 = state();
        s3.set_persist_path(legacy.clone());
        s3.load_persisted();
        assert_eq!(s3.view_items_of(Store::History)[0].content, "old text");
        assert!(s3.view_items_of(Store::History)[0].is_text());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn evicted_and_deleted_clips_release_their_png_files() {
        let dir = std::env::temp_dir().join(format!("ripcut-prune-{}", std::process::id()));
        let images = dir.join("images");
        let s = state();
        s.set_images_dir(images.clone());

        // capture→push in order, like the watcher does
        let a = s.capture_image(fake_rgba(), 2, 2).unwrap();
        s.push_item(a);
        let b = s
            .capture_image(fake_rgba().iter().map(|&c| c ^ 0xff).collect(), 2, 2)
            .unwrap();
        let file_b = match &b.kind {
            ItemKind::Image { file, .. } => file.clone(),
            _ => unreachable!(),
        };
        s.push_item(b);
        let file_a = format!("{}.png", {
            // a's file name: the first image's hash differs from b's
            let first = std::fs::read_dir(&images)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .find(|f| f != &file_b)
                .unwrap();
            first
        });

        // favoriting the displayed item ("b", newest) keeps its file
        s.favorite_selected();
        assert!(images.join(&file_b).exists(), "favorited image survives");

        // clear history: the favorited file must survive, the other goes
        s.clear_history();
        assert!(
            exists_in(&images, &file_b),
            "favorite's png survives clear_history"
        );
        assert!(
            !exists_in(&images, &file_a),
            "history-only image pruned after clear"
        );

        // orphan sweep at load: unreadable file with no referencing entry
        // (and a leftover `.part` from an interrupted write) are removed;
        // the favorited entry keeps its file.
        let orphan = images.join("0123456789abcdef.png");
        std::fs::write(&orphan, b"not an image").unwrap();
        std::fs::write(images.join("0123456789abcdef.part"), b"x").unwrap();
        let path = dir.join("stores.json");
        s.set_persist_path(path.clone());
        s.persist();
        let s2 = state();
        s2.set_images_dir(images.clone());
        s2.set_persist_path(path.clone());
        s2.load_persisted();
        assert!(!orphan.exists(), "orphan png pruned at load");
        assert!(!images.join("0123456789abcdef.part").exists());
        assert!(exists_in(&images, &file_b));

        // the store file holds hash references, never image bytes
        let stored = std::fs::read_to_string(path).unwrap();
        assert!(stored.len() < 500, "store stays small: paths only");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn exists_in(dir: &std::path::Path, name: &str) -> bool {
        dir.join(name).exists()
    }

    #[test]
    fn evicted_history_entries_prune_when_not_favorited() {
        let dir = std::env::temp_dir().join(format!("ripcut-evict-{}", std::process::id()));
        let images = dir.join("images");
        let s = AppState::with_limits(1);
        s.set_images_dir(images.clone());

        let a = s.capture_image(fake_rgba(), 2, 2).unwrap();
        let b = s
            .capture_image(fake_rgba().iter().map(|&b| b ^ 0xff).collect(), 2, 2)
            .unwrap();
        let file_a = match &a.kind {
            ItemKind::Image { file, .. } => file.clone(),
            _ => unreachable!(),
        };
        s.push_item(a);
        s.push_item(b); // evicts `a` (cap 1), its file must be pruned on persist
        assert!(!exists_in(&images, &file_a), "evicted image file pruned");
        assert_eq!(std::fs::read_dir(&images).unwrap().count(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_skips_image_items() {
        let s = state();
        s.push_history("alpha".into());
        s.set_images_dir(std::env::temp_dir().join("nonexistent"));
        let image_item = HistoryItem {
            content: "img-hash".into(),
            kind: ItemKind::Image {
                file: "img-hash.png".into(),
                width: 4,
                height: 4,
            },
            path: None,
        };
        s.push_item(image_item);

        // unfiltered: newest image at 0
        assert_eq!(s.selected_item().unwrap().content, "img-hash");

        // querying matches text only; images never pass a non-empty query
        let _ = s.toggle_search();
        s.push_search_char('a');
        assert!(s.view().items.iter().all(|i| i.is_text()));
        let _ = s.toggle_search();
        assert_eq!(s.view().items.len(), 2);
    }

    #[test]
    fn search_step_forward_walks_matches_in_reverse_then_wraps() {
        let s = state();
        s.push_history("alpha".into());
        s.push_history("beta".into());
        s.push_history("alphabet".into());
        let _ = s.toggle_search();
        s.push_search_char('a');
        s.push_search_char('l');
        s.push_search_char('p');
        assert_eq!(s.selected_item().unwrap().content, "alphabet");
        s.step_forward();
        assert_eq!(s.selected_item().unwrap().content, "alpha");
        s.step_forward();
        // wraps back to the first match
        assert_eq!(s.selected_item().unwrap().content, "alphabet");
    }

    #[test]
    fn search_jump_clamps_to_the_last_match() {
        let s = state();
        s.push_history("alpha".into());
        s.push_history("beta".into());
        s.push_history("alphabet".into());
        let _ = s.toggle_search();
        s.push_search_char('a');
        s.push_search_char('l');
        s.push_search_char('p');
        s.jump(9); // only 2 matches exist
        assert_eq!(s.selected_item().unwrap().content, "alpha");
    }

    #[test]
    fn editing_the_query_resets_search_selection() {
        let s = state();
        s.push_history("alpha".into());
        s.push_history("beta".into());
        s.push_history("alphabet".into());
        let _ = s.toggle_search();
        s.push_search_char('a');
        s.push_search_char('l');
        s.push_search_char('p');
        s.step_back();
        assert_eq!(s.selected_item().unwrap().content, "alpha"); // selection 1
        s.push_search_char('h'); // query becomes "alph", same matches
        assert_eq!(s.view().selection, 0);
        s.pop_search_char();
        assert_eq!(s.view().selection, 0);
        assert_eq!(s.view().query, "alp");
    }

    #[test]
    fn favoriting_while_searching_keeps_selection_in_range() {
        let s = state();
        s.push_history("alpha".into());
        s.push_history("beta".into());
        s.push_history("alphabet".into());
        let _ = s.toggle_search();
        s.push_search_char('a');
        s.push_search_char('l');
        s.push_search_char('p');
        s.step_back(); // selection 1 ("alpha")
        let after = s.favorite_selected(); // removes "alpha" from history
                                           // one match remains; selection clamps back into range
        assert_eq!(
            after
                .items
                .iter()
                .map(|i| i.content.as_str())
                .collect::<Vec<_>>(),
            vec!["alphabet"]
        );
        assert_eq!(s.selected_item().unwrap().content, "alphabet");
    }

    #[test]
    fn empty_query_search_shows_image_items() {
        let s = state();
        s.push_history("alpha".into());
        s.set_images_dir(std::env::temp_dir().join("nonexistent"));
        let image_item = HistoryItem {
            content: "img-hash".into(),
            kind: ItemKind::Image {
                file: "img-hash.png".into(),
                width: 4,
                height: 4,
            },
            path: None,
        };
        s.push_item(image_item);

        // opening search with an empty query keeps the full list, images included
        let _ = s.toggle_search();
        let view = s.view();
        assert!(view.searching);
        assert_eq!(view.items.len(), 2);
        assert_eq!(s.selected_item().unwrap().content, "img-hash");
    }

    #[test]
    fn save_to_file_copies_image_clips_as_png() {
        let dir = std::env::temp_dir().join(format!("ripcut-imgsave-{}", std::process::id()));
        let images = dir.join("images");
        std::fs::create_dir_all(&images).unwrap();
        let s = state();
        s.set_images_dir(images.clone());
        s.set_save_dir(dir.clone());
        let item = s.capture_image(fake_rgba(), 2, 2).unwrap();
        s.push_item(item);
        let saved = s.save_selected_to_file(false).unwrap();
        assert!(saved.to_string_lossy().ends_with(".png"));
        assert!(saved
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Clipping "));
        assert_eq!(image::open(&saved).unwrap().width(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
