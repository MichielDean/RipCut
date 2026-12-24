//! Clipboard history app state, split into two stores (main + favorites),
//! selected per store. All state is owned here; the frontend is a pure view.
//! Both stores persist to JSON on every mutation. The pure store model lives
//! in store.rs; the image lifecycle lives beside the cache in imagestore.rs.

pub use crate::store::{HistoryItem, ItemKind, Store, StoreView};
use crate::store::{StoreGuard, StoreState};
use crate::storefile::StoreFile;
use crate::sync::lock;
use std::path::PathBuf;
use std::sync::Mutex;

const DEFAULT_MAX_ITEMS: usize = 100;

/// Image files an entry keeps alive: the one walk beside ItemKind that
/// every mutation's evicted derivation goes through. Shared by the
/// single-entry removal, the store drain, and the evicting pushes.
fn referenced_image_files(item: &HistoryItem) -> Vec<String> {
    match &item.kind {
        ItemKind::Image { file, .. } => vec![file.clone()],
        ItemKind::Text => Vec::new(),
    }
}

#[derive(Debug, Default, Clone)]
pub struct AppStatePaths {
    /// The persisted-store file handle; None keeps persistence off
    /// (e.g. shots mode builds `StoreFile::unavailable` instead — pass
    /// None here is equivalent).
    pub store_file: Option<StoreFile>,
    /// Clipping save directory.
    pub save_dir: Option<PathBuf>,
    /// Directory holding captured PNGs (app data "images").
    pub images_dir: Option<PathBuf>,
}

#[cfg(test)]
pub mod testutil {
    //! Shared test scaffolding: per-test temp dirs, state path builders, and
    //! one fake RGBA pattern for the image paths.
    use super::AppStatePaths;
    use crate::storefile::StoreFile;
    use crate::storefile::testutil::FakeKey;
    use std::path::{Path, PathBuf};

    /// The store-file path builder: one deterministic fake key per path,
    /// so every AppState instance pointing at the same file shares one
    /// key by construction (the round trips depend on it).
    pub fn persist(path: &Path) -> AppStatePaths {
        persist_with(
            path,
            FakeKey::with(FakeKey::derived_from(&path.to_string_lossy())),
        )
    }

    /// The store-file builder simulating an unavailable keychain: the same
    /// file loads as parked and a save writes nothing (persistence pauses
    /// — encrypted or never written, save side never plaintext).
    pub fn persist_without_keys(path: &Path) -> AppStatePaths {
        persist_with(path, FakeKey::gone())
    }

    fn persist_with(path: &Path, fake: FakeKey) -> AppStatePaths {
        AppStatePaths {
            store_file: Some(StoreFile::new(path.to_path_buf(), fake)),
            ..Default::default()
        }
    }

    /// A fresh per-test temp dir keyed by label and process id; an existing
    /// tree is cleared so tests always start empty.
    pub fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ripcut-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Removes a test temp tree, tolerating absence.
    pub fn clean(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The images-dir builder (captured PNGs land here).
    /// The shots-mode paths: an unavailable store file (its own load is a
    /// quiet no-op), no save dir.
    pub fn persist_unavailable() -> AppStatePaths {
        AppStatePaths {
            store_file: Some(crate::storefile::StoreFile::unavailable()),
            ..Default::default()
        }
    }

    pub fn images(dir: &Path) -> AppStatePaths {
        AppStatePaths {
            images_dir: Some(dir.to_path_buf()),
            ..Default::default()
        }
    }

    /// The save-dir builder (clipping exports land here).
    pub fn save(dir: &Path) -> AppStatePaths {
        AppStatePaths {
            save_dir: Some(dir.to_path_buf()),
            ..Default::default()
        }
    }

    impl AppStatePaths {
        pub fn with_images(self, dir: &Path) -> Self {
            Self {
                images_dir: Some(dir.to_path_buf()),
                ..self
            }
        }
    }

    /// A simple 2x2 RGBA pattern (four distinct colors): the canonical fake
    /// image fixture for every capture test.
    pub fn fake_rgba() -> Vec<u8> {
        vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
        ]
    }
}

pub(crate) struct AppState {
    pub(crate) images: crate::imagestore::ImageCache,
    pub(crate) history: Mutex<StoreState>,
    pub(crate) favorites: Mutex<StoreState>,
    pub(crate) active: Mutex<Store>,
    pub(crate) search: Mutex<Search>,
    pub(crate) self_paste: crate::selfpaste::Guard,
    pub(crate) store_file: Mutex<Option<StoreFile>>,
    pub(crate) save_dir: Mutex<Option<PathBuf>>,
    /// When loading found an unreadable store: the user-facing message the
    /// bezel shows once (the store starts fresh instead of crashing).
    pub(crate) notice: Mutex<Option<String>>,
}

#[derive(Default)]
pub(crate) struct Search {
    active: bool,
    query: String,
    selection: usize,
}

/// The bezel's search mode as a deep module: the filtered view, the
/// selection that walks matches only, and the clamp-after-mutation rule
/// all live behind one small interface. The store hands it items; the
/// AppState face speaks view + selection, never the filter mechanics.
impl Search {
    /// The filtered projection: which items survive the query, and which
    /// index the selection points at. Non-empty queries match text only;
    /// an empty query passes every item, images included.
    fn project(&self, items: &[HistoryItem]) -> (Vec<HistoryItem>, usize) {
        let q = self.query.to_lowercase();
        let filtered: Vec<HistoryItem> = items
            .iter()
            .filter(|i| q.is_empty() || Self::text_matches(i, &q))
            .cloned()
            .collect();
        (filtered, self.selection)
    }

    /// Whether a lowercase query matches an item.
    fn text_matches(item: &HistoryItem, lowercase_query: &str) -> bool {
        item.is_text() && item.content.to_lowercase().contains(lowercase_query)
    }

    /// Move the selection by one within the filtered matches, stopping at
    /// the ends (a positive step reads older matches, like the bezel walk).
    /// A no-op match set never moves the selection.
    fn step(&mut self, delta: isize, items: &[HistoryItem]) {
        let (filtered, _) = self.project(items);
        let len = filtered.len();
        if len == 0 {
            return;
        }
        self.selection = (self.selection as isize + delta).clamp(0, len as isize - 1) as usize;
    }

    /// Set the selection, clamped into the filtered matches.
    fn clamp(&mut self, position: usize, items: &[HistoryItem]) {
        let (filtered, _) = self.project(items);
        self.selection = position.min(filtered.len().saturating_sub(1));
    }

    /// After a mutation removed an item the selection may point past the
    /// matches: pull it back into range against the (new) items. Safe to
    /// run unconditionally: while inactive the query is always empty (the
    /// only paths that deactivate also clear it), so the projection equals
    /// the store and the clamp is a no-op overwritten by the next
    /// toggle_search's reset anyway.
    fn reclamp(&mut self, items: &[HistoryItem]) {
        let selection = self.selection;
        self.clamp(selection, items);
    }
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
            self_paste: crate::selfpaste::Guard::new(),
            images: crate::imagestore::ImageCache::none(),
            store_file: Mutex::new(None),
            save_dir: Mutex::new(None),
            notice: Mutex::new(None),
        }
    }

    pub fn set_limits(&self, history_limit: usize) {
        let limit = history_limit.max(1);
        lock(&self.history).max_items = limit;
        lock(&self.favorites).max_items = limit;
    }

    /// Opens the app state on the given paths: directories configured and
    /// the persisted store loaded, in one call — the ordering constraint
    /// (images_dir known before the load hydrates image paths) becomes the
    /// method's shape instead of a prose ordering between two calls. The
    /// load is always run: a shots-mode store file is unavailable, its load
    /// is a quiet no-op, and its orphan prune is skipped with it — the
    /// prune only runs after the load actually read from a real store.
    /// Callers in shots mode still pass no images_dir (nothing there to
    /// hydrate), but the load path itself can no longer sweep a real one.
    pub fn open(&self, paths: AppStatePaths) {
        let AppStatePaths {
            store_file,
            save_dir,
            images_dir,
        } = paths;
        *lock(&self.store_file) = store_file;
        *lock(&self.save_dir) = save_dir;
        self.images.set_dir(images_dir);
        self.load_persisted();
    }

    /// Clear the main history store (favorites stay).
    pub fn clear_history(&self) {
        self.remove_all(Store::History);
    }

    /// Remove every entry of one store through the Mutation seam: the
    /// reference walk happens once, and release plus persistence flow
    /// through commit_mutation. Callers never hand-derive evicted files.
    pub(crate) fn remove_all(&self, store: Store) -> StoreView {
        let evicted = {
            let mut store_state = self.store_of(store);
            let evicted: Vec<String> = store_state
                .items
                .iter()
                .flat_map(referenced_image_files)
                .collect();
            store_state.items.clear();
            store_state.selection = 0;
            evicted
        };
        self.commit_mutation(evicted);
        self.view()
    }

    /// One commit at the seam every eviction-bearing store mutation flows
    /// through: the evicted files are released against both stores'
    /// reference set, and the serialized state lands on disk. Callers
    /// never hand-run the image-cache GC or persistence; the reference
    /// rule gets one owner. (Pure selection steps persist without the
    /// seam — nothing evicts.)
    fn commit_mutation(&self, evicted: Vec<String>) {
        self.delete_unreferenced_images(evicted);
        self.persist();
    }

    /// One removal through the Mutation seam: take the entry identified
    /// by content out of a store, release its image file through the
    /// reference GC, persist, and reclamp the selection. Every
    /// remove-one-entry mutation flows through here; callers never
    /// hand-derive evicted files or hand-run release and persistence.
    fn remove_item(&self, store: Store, content: &str) -> StoreView {
        // The take guard must drop before any commit-time lock: a guard
        // held across an if-let scrutinee body would self-deadlock the
        // store mutex the seam re-locks while committing.
        let item = self.store_of(store).take_content(content);
        if let Some(item) = item {
            self.commit_mutation(referenced_image_files(&item));
            self.reclamp_selection();
        }
        self.view()
    }

    fn active(&self) -> Store {
        *lock(&self.active)
    }

    fn store_of(&self, store: Store) -> StoreGuard<'_> {
        match store {
            Store::History => lock(&self.history),
            Store::Favorites => lock(&self.favorites),
        }
    }

    /// Persist both stores: a snapshot of their items handed to the
    /// store-file module, which owns the whole disk round trip
    /// (encrypt, atomic write, sidecar cleanup). No-op without a store
    /// file (shots mode).
    fn persist(&self) {
        let Some(sf) = lock(&self.store_file).clone() else {
            return;
        };
        let snapshot = crate::storefile::Snapshot {
            history: lock(&self.history).items.iter().cloned().collect(),
            favorites: lock(&self.favorites).items.iter().cloned().collect(),
        };
        sf.save(&snapshot);
    }

    fn load_persisted(&self) {
        let Some(sf) = lock(&self.store_file).clone() else {
            return;
        };
        let verdict = sf.load();
        if let Some(message) = verdict.notice() {
            // the parked/corrupt store starts fresh instead of crashing;
            // the bezel shows this once and forgets it
            *lock(&self.notice) = Some(message);
        }
        if let Some(snapshot) = verdict.snapshot() {
            for persisted in snapshot.favorites.into_iter().rev() {
                lock(&self.favorites)
                    .items
                    .push_front(self.hydrate_image_path(persisted));
            }
            for persisted in snapshot.history.into_iter().rev() {
                lock(&self.history)
                    .items
                    .push_front(self.hydrate_image_path(persisted));
            }
        }
        // The orphan prune sees the loaded reference set: a real store's
        // load (even a Fresh one) prunes the cache, while an unavailable
        // store-file handle (shots mode) stops here — an empty reference
        // set against a real images dir must never sweep.
        if sf.is_available() {
            self.prune_images();
        }
    }

    /// A message about the persisted store (corruption / locked notice) for
    /// the bezel to surface, taking it (shown once).
    pub fn take_notice(&self) -> Option<String> {
        lock(&self.notice).take()
    }

    pub fn push_history(&self, content: String) -> bool {
        self.push_item(HistoryItem::text(content))
    }

    /// Capture a new item (text or image) into the history store.
    pub fn push_item(&self, item: HistoryItem) -> bool {
        let (pushed, evicted) = self.store_of(Store::History).push(item);
        if pushed {
            self.commit_mutation(evicted);
        }
        pushed
    }

    /// Items of the active store that survive the active query. Selection
    /// indexes into this filtered list while searching.
    /// Bezel-manager convention: after a paste, move the used clip to the top.
    pub fn promote_pasted(&self) {
        let active = self.active();
        if let Some(item) = self.search_selected_item() {
            let evicted = self.store_of(active).bring_to_front(&item.content);
            self.commit_mutation(evicted);
            self.reclamp_selection();
        }
    }

    pub fn mark_self_paste(&self, content: &str) {
        self.self_paste.mark(content);
    }

    /// True when `signature` (clipboard text, or an image's pixel hash)
    /// matches a clip this app pasted within the suppression window.
    pub fn is_recent_self_paste(&self, signature: &str) -> bool {
        self.self_paste.recent(signature)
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
        lock(&self.search).active
    }

    /// The active store's items as a snapshot: the input Search's methods read.
    fn active_items(&self) -> Vec<HistoryItem> {
        self.store_of(self.active()).items.iter().cloned().collect()
    }

    /// Move the search selection by one within the filtered matches.
    fn search_step(&self, delta: isize) {
        let items = self.active_items();
        lock(&self.search).step(delta, &items);
    }

    /// Set the search selection, clamped into the filtered matches.
    fn search_clamp(&self, position: usize) {
        let items = self.active_items();
        lock(&self.search).clamp(position, &items);
    }

    /// Toggle which store the bezel walks through; clears the search, since
    /// matches from the other store would be confusing mid-search.
    pub fn toggle_store(&self) -> StoreView {
        *lock(&self.active) = self.active().opposite();
        lock(&self.search).query.clear();
        self.view()
    }

    /// Move the selected item of the current store into favorites (front).
    pub fn favorite_selected(&self) -> StoreView {
        let active = self.active();
        let selected = self.search_selected_item();
        if let Some(item) = selected {
            self.store_of(active).take_content(&item.content);
            let evicted = self.store_of(Store::Favorites).prepend_favorite(item);
            self.commit_mutation(evicted);
            self.reclamp_selection();
        }
        self.view()
    }

    /// Delete the selected item from the active store only (the bezel's
    /// Delete and Backspace keys outside search). The removal flows
    /// through the one Mutation seam: image-backed entries release
    /// their PNG via the reference-counted GC, an empty selection is a
    /// clean no-op, the search query survives and the selection
    /// reclamps onto the remaining matches.
    pub fn delete_selected(&self) -> StoreView {
        if let Some(item) = self.search_selected_item() {
            return self.remove_item(self.active(), &item.content);
        }
        self.view()
    }

    /// Save the selected item to a Desktop clipping file (the S key).
    /// Text clips become .txt; image clips are copied as .png.
    pub fn save_selected_to_file(&self) -> Option<PathBuf> {
        self.save_item(&self.search_selected_item()?)
    }

    /// The Shift+S composition: save and remove. One selection read makes
    /// the saved entry and the removed entry the same entry, and the
    /// removal flows through the Mutation seam only when the save
    /// succeeded — a failed save never discards the entry.
    pub fn save_selected_and_remove(&self) -> Option<PathBuf> {
        let active = self.active();
        let item = self.search_selected_item()?;
        let path = self.save_item(&item);
        if path.is_some() {
            self.remove_item(active, &item.content);
        }
        path
    }

    /// The Desktop write itself, with no selection or removal mechanics.
    fn save_item(&self, item: &HistoryItem) -> Option<PathBuf> {
        let dir = lock(&self.save_dir).clone()?;
        match &item.kind {
            ItemKind::Text => crate::clippings::save_text(&dir, &item.content),
            ItemKind::Image { file, .. } => {
                let source = self.image_path(file)?;
                crate::clippings::save_image(&dir, &source)
            }
        }
    }

    /// The item to paste: the selected (query-filtered) item of the active store.
    pub fn selected_item(&self) -> Option<HistoryItem> {
        self.search_selected_item()
    }

    pub fn view(&self) -> StoreView {
        self.view_for(self.active())
    }

    /// Exit search mode and reset the query (called after a paste completes).
    pub fn clear_search(&self) {
        let mut search = lock(&self.search);
        *search = Search::default();
    }

    /// Tab toggles search mode.
    pub fn toggle_search(&self) -> StoreView {
        let mut search = lock(&self.search);
        search.active = !search.active;
        search.query.clear();
        search.selection = 0;
        drop(search);
        self.view()
    }

    pub fn push_search_char(&self, ch: char) -> StoreView {
        let mut search = lock(&self.search);
        search.query.push(ch);
        search.selection = 0;
        drop(search);
        self.view()
    }

    pub fn pop_search_char(&self) -> StoreView {
        let mut search = lock(&self.search);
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
        let items = self.active_items();
        lock(&self.search).reclamp(&items);
    }

    fn view_for(&self, active: Store) -> StoreView {
        let search = lock(&self.search);
        let store = self.store_of(active);
        // Searching projects the filtered list through the Search module;
        // idle browsing shows the full list at the store's selection. The
        // view struct is otherwise identical.
        let all: Vec<HistoryItem> = store.items.iter().cloned().collect();
        let (items, selection): (Vec<HistoryItem>, usize) = if search.active {
            search.project(&all)
        } else {
            (all, store.selection)
        };
        StoreView {
            store: active,
            selection: selection.min(items.len().saturating_sub(1)),
            searching: search.active,
            query: search.query.clone(),
            items,
        }
    }

    pub fn view_items_of(&self, store: Store) -> Vec<HistoryItem> {
        self.store_of(store).items.iter().cloned().collect()
    }
}

// ── Focused bezel: the WEBVIEW owns bezel keys while focused ──
// The webview dispatches these by command-name string; the command wrappers
// live in the executor so the webview path and the key-stream path stay
// identical by construction.

/// One-shot user-visible notice about the persisted store (a corrupted or
/// keychain-locked store starts fresh instead of crashing); the bezel shows
/// this and forgets it. None when the store loaded cleanly.
#[tauri::command]
pub fn encryption_notice(state: tauri::State<AppState>) -> Option<String> {
    state.take_notice()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        AppState::with_limits(5)
    }

    /// Item contents of a store, newest first.
    fn contents(s: &AppState, store: Store) -> Vec<String> {
        s.view_items_of(store)
            .iter()
            .map(|i| i.content.clone())
            .collect()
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

    // A shots-shaped open (an unavailable store file, a real-shaped images
    // dir) must not sweep the images dir: the load's orphan prune runs
    // against an empty reference set, and the caller's guard is the None
    // images dir. Planted files survive; the production caller passes
    // None in shots mode — this pins the coupling against re-fusing.
    #[test]
    fn a_shots_shaped_open_never_prunes_the_images_dir() {
        let dir = testutil::temp_dir("shots-images");
        let images = dir.join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("entry.png"), b"png").unwrap();
        std::fs::write(images.join("capture.png.part"), b"part").unwrap();
        let s = state();
        s.open(testutil::persist_unavailable().with_images(&images));
        assert!(
            images.join("entry.png").exists(),
            "planted entry png deleted"
        );
        assert!(
            images.join("capture.png.part").exists(),
            "planned part file deleted"
        );
        assert!(
            s.view_items_of(Store::History).is_empty(),
            "unavailable store loads nothing"
        );
        testutil::clean(&dir);
    }

    #[test]
    fn a_parked_corrupt_store_starts_fresh_and_the_notice_is_one_shot() {
        let dir = testutil::temp_dir("parked");
        let path = dir.join("stores.json");
        // envelope-shaped but undecryptable: the storefile module parks it
        std::fs::write(&path, r#"{"v":1,"enc":"aes-256-gcm","data":"AAAA"}"#).unwrap();
        let s = state();
        s.open(testutil::persist(&path));
        assert!(
            s.view_items_of(Store::History).is_empty(),
            "fresh start, no crash"
        );
        let notice = s.take_notice();
        assert!(notice.is_some(), "user-visible notice set");
        assert!(
            dir.join("stores.json.corrupt").exists(),
            "corrupt backup kept"
        );
        // the notice is one-shot and the fresh store persists over it
        assert!(s.take_notice().is_none());
        s.push_history("new clip".into());
        assert_eq!(s.view_items_of(Store::History).len(), 1);
        assert!(path.exists(), "the fresh store re-created the file");
        testutil::clean(&dir);
    }

    #[test]
    fn a_keyless_load_parks_the_store_locked() {
        let dir = testutil::temp_dir("keyless");
        let path = dir.join("stores.json");
        // plant a valid encrypted store with a keyed fake, then load it
        // through the keyless builder (the parked-keychain simulation)
        let key = crate::storefile::FakeKey::derived_from("keyless");
        crate::storefile::StoreFile::new(path.clone(), crate::storefile::FakeKey::with(key)).save(
            &crate::storefile::Snapshot {
                history: vec![HistoryItem::text("precious".into())],
                favorites: Vec::new(),
            },
        );
        let s = state();
        s.open(testutil::persist_without_keys(&path));
        assert!(
            s.view_items_of(Store::History).is_empty(),
            "starts fresh while locked"
        );
        let notice = s.take_notice().unwrap();
        assert!(notice.contains("encrypted history locked away"));
        assert!(!path.exists(), "file parked as .locked");
        assert!(dir.join("stores.json.locked").exists(), "bytes kept");
        testutil::clean(&dir);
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
        // stops at the oldest instead of wrapping
        assert_eq!(s.selected_item().unwrap().content, "a");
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
    fn a_mutation_persists_without_the_caller_calling_persist() {
        let dir = testutil::temp_dir("autop");
        let path = dir.join("stores.json");

        let s = state();
        s.open(testutil::persist(&path));
        s.push_history("auto".into());
        // a fresh store on the same file sees the mutation: persistence happened
        // inside push_history, not because any caller called persist
        let s2 = state();
        s2.open(testutil::persist(&path));
        let restored = contents(&s2, Store::History);
        assert_eq!(restored, vec!["auto"]);
        testutil::clean(&dir);
    }

    #[test]
    fn persistence_round_trips_both_stores() {
        let dir = testutil::temp_dir("test");
        let path = dir.join("stores.json");

        let s = state();
        s.open(testutil::persist(&path));
        s.push_history("h1".into());
        s.push_history("h2".into());
        s.store_of(Store::Favorites)
            .prepend_favorite(HistoryItem::text("fav1".into()));
        s.persist();

        let s2 = state();
        s2.open(testutil::persist(&path));
        let restored = contents(&s2, Store::History);
        assert_eq!(restored, vec!["h2", "h1"]);
        let favs = contents(&s2, Store::Favorites);
        assert_eq!(favs, vec!["fav1"]);

        testutil::clean(&dir);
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
        let dir = testutil::temp_dir("save");
        let s = state();
        s.open(testutil::save(&dir));
        s.push_history("clipping body".into());
        let path = s.save_selected_to_file().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "clipping body");
        // saving alone removes nothing; the executor composes the removal
        assert_eq!(s.view().items.len(), 1);
        testutil::clean(&dir);
    }

    #[test]
    fn capture_image_writes_png_and_round_trips_identity() {
        let dir = testutil::temp_dir("img");
        let s = state();
        s.open(testutil::images(&dir));

        let item = s.capture_image(testutil::fake_rgba(), 2, 2).unwrap();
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
        assert!(
            item.path
                .as_ref()
                .unwrap()
                .starts_with(dir.to_string_lossy().as_ref())
        );

        // decoded size matches capture
        let decoded = image::open(&path).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (width, height));

        // identical pixels: same hash, same entry (deduped via content)
        let again = s.capture_image(testutil::fake_rgba(), 2, 2).unwrap();
        assert_eq!(again.content, item.content);

        // empty pixels refused
        assert!(s.capture_image(Vec::new(), 0, 0).is_none());

        // image items land in history like text
        assert!(s.push_item(item));
        assert!(!s.view_items_of(Store::History).is_empty());
        assert!(s.selected_item().unwrap().path.is_some());

        testutil::clean(&dir);
    }

    #[test]
    fn image_items_persist_via_hash_references() {
        let dir = testutil::temp_dir("imgp");
        let images = dir.join("images");
        let path = dir.join("stores.json");

        let s = state();
        s.open(testutil::persist(&path).with_images(&images));
        let item = s.capture_image(testutil::fake_rgba(), 2, 2).unwrap();
        s.push_item(HistoryItem::text("before".into()));
        s.push_item(item);
        s.persist();

        let s2 = state();
        s2.open(testutil::persist(&path).with_images(&images));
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
        s3.open(testutil::persist(&legacy));
        assert_eq!(s3.view_items_of(Store::History)[0].content, "old text");
        assert!(s3.view_items_of(Store::History)[0].is_text());

        testutil::clean(&dir);
    }

    #[test]
    fn evicted_and_deleted_clips_release_their_png_files() {
        let dir = testutil::temp_dir("prune");
        let images = dir.join("images");
        let s = state();
        s.open(testutil::images(&images));

        // capture→push in order, like the watcher does
        let a = s.capture_image(testutil::fake_rgba(), 2, 2).unwrap();
        s.push_item(a);
        let b = s
            .capture_image(
                testutil::fake_rgba().iter().map(|&c| c ^ 0xff).collect(),
                2,
                2,
            )
            .unwrap();
        let file_b = match &b.kind {
            ItemKind::Image { file, .. } => file.clone(),
            _ => unreachable!(),
        };
        s.push_item(b);
        let file_a = format!("{}.png", {
            // a's file name: the first image's hash differs from b's
            std::fs::read_dir(&images)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .find(|f| f != &file_b)
                .unwrap()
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
        s.open(testutil::persist(&path));
        s.persist();
        let s2 = state();
        s2.open(testutil::persist(&path).with_images(&images));
        assert!(!orphan.exists(), "orphan png pruned at load");
        assert!(!images.join("0123456789abcdef.part").exists());
        assert!(exists_in(&images, &file_b));

        // the store file holds hash references, never image bytes
        let stored = std::fs::read_to_string(path).unwrap();
        assert!(stored.len() < 500, "store stays small: paths only");

        testutil::clean(&dir);
    }

    fn exists_in(dir: &std::path::Path, name: &str) -> bool {
        dir.join(name).exists()
    }

    #[test]
    fn evicted_history_entries_prune_when_not_favorited() {
        let dir = testutil::temp_dir("evict");
        let images = dir.join("images");
        let s = AppState::with_limits(1);
        s.open(testutil::images(&images));

        let a = s.capture_image(testutil::fake_rgba(), 2, 2).unwrap();
        let b = s
            .capture_image(
                testutil::fake_rgba().iter().map(|&b| b ^ 0xff).collect(),
                2,
                2,
            )
            .unwrap();
        let file_a = match &a.kind {
            ItemKind::Image { file, .. } => file.clone(),
            _ => unreachable!(),
        };
        s.push_item(a);
        s.push_item(b); // evicts `a` (cap 1), its file must be pruned on persist
        assert!(!exists_in(&images, &file_a), "evicted image file pruned");
        assert_eq!(std::fs::read_dir(&images).unwrap().count(), 1);

        testutil::clean(&dir);
    }

    #[test]
    fn search_skips_image_items() {
        let s = state();
        s.push_history("alpha".into());
        s.open(testutil::images(&std::env::temp_dir().join("nonexistent")));
        let image_item = HistoryItem {
            content: "img-hash".into(),
            kind: ItemKind::Image {
                file: "img-hash.png".into(),
                width: 4,
                height: 4,
            },
            path: None,
            html: None,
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
    fn search_steps_stop_at_the_match_ends() {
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
        // stops at the newest match instead of wrapping
        assert_eq!(s.selected_item().unwrap().content, "alphabet");
        s.step_back();
        assert_eq!(s.selected_item().unwrap().content, "alpha");
        s.step_back();
        // stops at the oldest match instead of wrapping
        assert_eq!(s.selected_item().unwrap().content, "alpha");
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
    fn deleting_removes_the_selected_item_and_clamps() {
        let s = state();
        s.push_history("a".into());
        s.push_history("b".into());
        s.push_history("c".into());
        s.step_back(); // selection on "b"
        let after = s.delete_selected();
        let names: Vec<&str> = after.items.iter().map(|i| i.content.as_str()).collect();
        assert_eq!(names, vec!["c", "a"], "only the selected item is removed");
        assert_eq!(after.selection, 1, "selection clamps onto the next item");
        assert_eq!(s.selected_item().unwrap().content, "a");
    }

    #[test]
    fn deleting_only_touches_the_active_store() {
        let s = state();
        s.push_history("a".into());
        s.push_history("b".into());
        let _ = s.favorite_selected(); // favorite "b" (removes it from history)
        s.toggle_store(); // now on favorites
        let after = s.delete_selected();
        assert_eq!(after.items.len(), 0, "the favorites item is deleted");
        let items = s.view_items_of(Store::History);
        let history: Vec<&str> = items.iter().map(|i| i.content.as_str()).collect::<Vec<_>>();
        assert_eq!(history, vec!["a"], "the other store is untouched");
    }

    #[test]
    fn deleting_while_searching_keeps_the_query_and_clamps() {
        let s = state();
        s.push_history("alpha".into());
        s.push_history("beta".into());
        s.push_history("alphabet".into());
        let _ = s.toggle_search();
        s.push_search_char('a');
        s.push_search_char('l');
        s.push_search_char('p');
        let after = s.delete_selected(); // deletes "alphabet" (selection 0)
        let names: Vec<&str> = after.items.iter().map(|i| i.content.as_str()).collect();
        assert_eq!(names, vec!["alpha"]);
        assert_eq!(after.query, "alp", "the query survives");
        assert!(after.searching);
        assert_eq!(after.selection, 0, "selection clamped onto remaining match");
        assert_eq!(s.selected_item().unwrap().content, "alpha");
    }

    #[test]
    fn deleting_from_an_empty_selection_is_a_noop() {
        let s = state();
        let after = s.delete_selected();
        assert!(after.items.is_empty());
        assert_eq!(after.selection, 0);
    }

    #[test]
    fn deleted_image_clip_releases_its_png_file() {
        let dir = testutil::temp_dir("delimg");
        let images = dir.join("images");
        let s = state();
        s.open(testutil::images(&images));
        let a = s.capture_image(testutil::fake_rgba(), 2, 2).unwrap();
        let file = match &a.kind {
            ItemKind::Image { file, .. } => file.clone(),
            _ => unreachable!(),
        };
        s.push_item(a);
        // a favorited copy in the other store keeps its reference count:
        let _ = s.favorite_selected(); // moves it to favorites and out of history — GC keeps the file
        assert!(exists_in(&images, &file), "favorited copy keeps its png");

        // toggle to favorites and delete the only referencing entry:
        s.toggle_store();
        s.delete_selected();
        assert!(
            !exists_in(&images, &file),
            "png pruned when the last reference is deleted"
        );
        testutil::clean(&dir);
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
        s.open(testutil::images(&std::env::temp_dir().join("nonexistent")));
        let image_item = HistoryItem {
            content: "img-hash".into(),
            kind: ItemKind::Image {
                file: "img-hash.png".into(),
                width: 4,
                height: 4,
            },
            path: None,
            html: None,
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
        let dir = testutil::temp_dir("imgsave");
        let images = dir.join("images");
        let s = state();
        s.open(testutil::save(&dir).with_images(&images));
        let item = s.capture_image(testutil::fake_rgba(), 2, 2).unwrap();
        s.push_item(item);
        let saved = s.save_selected_to_file().unwrap();
        assert!(saved.to_string_lossy().ends_with(".png"));
        assert!(
            saved
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("Clipping ")
        );
        assert_eq!(image::open(&saved).unwrap().width(), 2);

        testutil::clean(&dir);
    }

    /// The Shift+S composition: the saved entry and the removed entry
    /// are one selection read, and the removal lands only on success.
    #[test]
    fn save_and_remove_deletes_only_the_saved_entry() {
        let dir = testutil::temp_dir("saveremove");
        let s = state();
        s.open(testutil::save(&dir));
        s.push_history("kept".into());
        s.push_history("saved body".into());
        let path = s.save_selected_and_remove().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "saved body");
        let items: Vec<String> = s.view().items.iter().map(|i| i.content.clone()).collect();
        assert_eq!(items, vec!["kept".to_string()]);
        testutil::clean(&dir);
    }

    /// A failed save removes nothing: the entry is never lost.
    #[test]
    fn a_failed_save_keeps_the_entry() {
        let s = state(); // no save dir configured: every save fails
        s.push_history("stays".into());
        assert!(s.save_selected_to_file().is_none());
        assert!(s.save_selected_and_remove().is_none());
        assert_eq!(s.view().items.len(), 1);
    }

    /// A failed write with a configured dir also retains the entry.
    #[test]
    #[cfg(unix)]
    fn an_unwritable_save_dir_keeps_the_entry() {
        use std::os::unix::fs::PermissionsExt;
        let dir = testutil::temp_dir("saverw");
        testutil::clean(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // no write permission on the destination directory
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let s = state();
        s.open(testutil::save(&dir));
        s.push_history("stays".into());
        let saved = s.save_selected_and_remove();
        assert!(saved.is_none());
        assert_eq!(s.view().items.len(), 1);
        // restore permissions so the cleanup can remove the tree
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        testutil::clean(&dir);
    }

    /// The store drain is the two-adapter half of the Mutation seam:
    /// draining favorites releases its pngs through the same reference GC.
    #[test]
    fn remove_all_drains_favorites_and_releases_their_files() {
        let dir = testutil::temp_dir("drainfav");
        let images = dir.join("images");
        let s = state();
        s.open(testutil::images(&images));
        let item = s.capture_image(testutil::fake_rgba(), 2, 2).unwrap();
        let file = match &item.kind {
            ItemKind::Image { file, .. } => file.clone(),
            _ => unreachable!(),
        };
        s.push_item(item);
        s.favorite_selected();
        assert!(exists_in(&images, &file));
        let view = s.remove_all(Store::Favorites);
        assert!(view.items.is_empty(), "the drain clears the store");
        assert!(
            !exists_in(&images, &file),
            "favorites drain releases the png"
        );
        testutil::clean(&dir);
    }
}
