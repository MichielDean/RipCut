//! The pure clipboard store model: items, stores (history + favorites),
//! search-aware views and their on-disk serde form. No Tauri types live
//! here; state.rs orchestrates persistence and app state around this model.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Locks a mutex, recovering from poison: a panic while a lock is held must
/// not kill the clipboard watcher or the hotkey dispatch threads. The
/// poisoned-but-consistent store is used as-is.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// One entry identity, one naming rule: an image entry's cache file is its
/// content hash plus `.png`. Every reconstruction of the file name from a
/// content key goes through here, so identity and address can't diverge.
pub(crate) fn image_file(content: &str) -> String {
    format!("{content}.png")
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
    /// Rich clipboard flavor (text/html) captured alongside the plain text
    /// of a Text item; None for images and plain-text captures. The bezel
    /// previews `content`; paste-back writes the rich flavor so rich-text
    /// targets keep the formatting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

impl HistoryItem {
    pub fn text(content: String) -> Self {
        Self {
            content,
            kind: ItemKind::Text,
            path: None,
            html: None,
        }
    }

    /// A Text capture that carries a rich (text/html) flavor beside its
    /// plain content.
    pub fn rich(content: String, html: Option<String>) -> Self {
        Self {
            content,
            kind: ItemKind::Text,
            path: None,
            html,
        }
    }

    pub fn is_text(&self) -> bool {
        matches!(self.kind, ItemKind::Text)
    }
}

/// On-disk persisted form. Legacy stores.json files hold plain strings
/// (text) — the untagged enum keeps those readable unchanged.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum PersistedItem {
    Image {
        image: String,
        width: u32,
        height: u32,
    },
    /// Text captures carrying a rich (text/html) flavor persist as an
    /// object; plain-text items stay plain strings exactly as in every
    /// existing stores.json.
    Html {
        text: String,
        html: String,
    },
    Text(String),
}

impl From<&HistoryItem> for PersistedItem {
    fn from(item: &HistoryItem) -> Self {
        match &item.kind {
            ItemKind::Text => match &item.html {
                Some(html) => PersistedItem::Html {
                    text: item.content.clone(),
                    html: html.clone(),
                },
                None => PersistedItem::Text(item.content.clone()),
            },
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
                    file: crate::store::image_file(&image),
                    width,
                    height,
                },
                path: None,
                html: None,
            },
            PersistedItem::Html { text, html } => Self {
                content: text,
                kind: ItemKind::Text,
                path: None,
                html: Some(html),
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

impl Store {
    pub(crate) fn opposite(self) -> Store {
        match self {
            Store::History => Store::Favorites,
            Store::Favorites => Store::History,
        }
    }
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
pub(crate) struct PersistedStores {
    pub(crate) history: Vec<PersistedItem>,
    pub(crate) favorites: Vec<PersistedItem>,
}

pub(crate) struct StoreState {
    pub(crate) items: VecDeque<HistoryItem>,
    pub(crate) selection: usize,
    pub(crate) max_items: usize,
}

pub(crate) type StoreGuard<'a> = std::sync::MutexGuard<'a, StoreState>;

impl StoreState {
    /// Truncate to `max`, returning image files of the dropped items.
    pub(crate) fn truncate_and_evicted(
        items: &mut VecDeque<HistoryItem>,
        max: usize,
    ) -> Vec<String> {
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

    pub(crate) fn new(max_items: usize) -> Self {
        Self {
            items: VecDeque::new(),
            selection: 0,
            max_items,
        }
    }

    pub(crate) fn push(&mut self, item: HistoryItem) -> (bool, Vec<String>) {
        // Richer flavor wins: a capture whose plain text matches an
        // existing entry replaces it instead of duplicating. The HTML
        // flavor flows in with the new capture; a plain capture matching
        // an HTML-bearing entry keeps the existing rich flavor.
        let existing = match self.items.iter().position(|i| i.content == item.content) {
            // Re-copying the newest plain clip captures nothing.
            Some(0) if item.html.is_none() => return (false, Vec::new()),
            Some(position) => Some((position, self.items[position].html.clone())),
            None => None,
        };
        let mut item = item;
        if let Some((_, existing_html)) = &existing {
            item.html = item.html.take().or_else(|| existing_html.clone());
        }
        if existing.is_some() {
            self.reselect_on_move(&item.content);
        }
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
                self.selection = self.selection.min(self.items.len().saturating_sub(1));
            } else if found < self.selection {
                self.selection -= 1;
            }
        }
        self.selection = self.selection.min(self.items.len().saturating_sub(1));
    }

    pub(crate) fn step_back(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.selection = (self.selection + 1) % self.items.len();
    }

    pub(crate) fn step_forward(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.selection = (self.selection + self.items.len() - 1) % self.items.len();
    }

    /// Remove an item by content (needed while a search filter is active,
    /// since the visible selection indexes the filtered list).
    /// Move an item to the front (Flycut's "move used clip to top").
    pub(crate) fn bring_to_front(&mut self, content: &str) -> Vec<String> {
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

    pub(crate) fn take_content(&mut self, content: &str) -> Option<HistoryItem> {
        let found = self.items.iter().position(|i| i.content == content)?;
        let item = self.items.remove(found)?;
        self.selection = self.selection.min(self.items.len().saturating_sub(1));
        Some(item)
    }

    pub(crate) fn jump(&mut self, position: usize) {
        if position < self.items.len() {
            self.selection = position;
        }
    }

    pub(crate) fn prepend_favorite(&mut self, item: HistoryItem) -> Vec<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> StoreState {
        StoreState::new(5)
    }

    #[test]
    fn plain_dedupe_behavior_is_unchanged() {
        let mut store = state();
        assert!(store.push(HistoryItem::text("a".into())).0);
        assert!(
            !store.push(HistoryItem::text("a".into())).0,
            "front re-copy is a no-op"
        );
        assert!(store.push(HistoryItem::text("b".into())).0);
        assert!(
            store.push(HistoryItem::text("a".into())).0,
            "re-copy moves to front"
        );
        assert_eq!(store.items.len(), 2);
        assert_eq!(store.items.front().unwrap().content, "a");
    }

    #[test]
    fn html_bearing_capture_replaces_the_plain_entry() {
        let mut store = state();
        store.push(HistoryItem::text("a".into()));
        store.push(HistoryItem::text("b".into()));
        let (pushed, _) = store.push(HistoryItem::rich("a".into(), Some("<b>a</b>".into())));
        assert!(pushed, "richer flavor captures over the plain entry");
        assert_eq!(store.items.len(), 2, "no duplicate entry");
        let rich = store.items.iter().find(|i| i.content == "a").unwrap();
        assert_eq!(rich.html.as_deref(), Some("<b>a</b>"));
    }

    #[test]
    fn html_bearing_capture_replaces_a_newest_entry_in_place() {
        let mut store = state();
        store.push(HistoryItem::text("a".into()));
        let (pushed, _) = store.push(HistoryItem::rich("a".into(), Some("<b>a</b>".into())));
        assert!(pushed);
        assert_eq!(store.items.len(), 1);
        assert!(store.items.front().unwrap().html.is_some());
    }

    #[test]
    fn plain_recapture_of_an_html_entry_is_a_noop_that_keeps_the_flavor() {
        let mut store = state();
        store.push(HistoryItem::rich("a".into(), Some("<b>a</b>".into())));
        let (pushed, _) = store.push(HistoryItem::text("a".into()));
        assert!(
            !pushed,
            "plain re-copy of the richest entry captures nothing"
        );
        assert_eq!(store.items.len(), 1);
        assert_eq!(
            store.items.front().unwrap().html.as_deref(),
            Some("<b>a</b>")
        );
    }

    #[test]
    fn html_flavor_round_trips_through_the_persisted_form() {
        let item = HistoryItem::rich("a".into(), Some("<b>a</b>".into()));
        let json = serde_json::to_string(&PersistedItem::from(&item)).unwrap();
        assert_eq!(json, r#"{"text":"a","html":"<b>a</b>"}"#);
        let restored: HistoryItem = serde_json::from_str::<PersistedItem>(&json).unwrap().into();
        assert_eq!(restored.content, "a");
        assert_eq!(restored.html.as_deref(), Some("<b>a</b>"));
    }

    #[test]
    fn legacy_plain_string_stores_still_load_as_text() {
        let restored: HistoryItem = serde_json::from_str::<PersistedItem>("\"a\"")
            .unwrap()
            .into();
        assert_eq!(restored.kind, ItemKind::Text);
        assert!(restored.html.is_none());
        // Plain text stays a plain string on disk.
        let plain = HistoryItem::text("a".into());
        assert_eq!(
            serde_json::to_string(&PersistedItem::from(&plain)).unwrap(),
            "\"a\""
        );
    }
}
