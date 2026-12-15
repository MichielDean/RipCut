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
                    file: crate::store::image_file(&image),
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
