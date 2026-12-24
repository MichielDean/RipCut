//! Image cache: the on-disk PNG files backing image entries.
//!
//! A file exists only while at least one entry, in either store, references
//! it. Hash-addressed: identical pixels reuse the file. Walk-state owns the
//! referenced set; the cache owns every disk decision behind its interface.

use crate::store::{HistoryItem, ItemKind, image_file};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

/// Content hash of raw RGBA bytes: the seam that mints an image entry's
/// identity. The cache names files from it, the watcher suppresses
/// self-pastes against it, and the store dedupes on it — one fact, one
/// producer.
pub(crate) fn image_identity(rgba: &[u8]) -> String {
    fnv1a_hex(rgba)
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// One captured image: the store-facing view. `content` is the entry's
/// identity (the pixel hash — the same string the store dedupes on),
/// `file` the hash-addressed name, `path` the absolute location for
/// display.
pub struct CachedImage {
    pub content: String,
    pub file: String,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

pub struct ImageCache {
    dir: Mutex<Option<PathBuf>>,
}

impl ImageCache {
    /// Directory holding captured PNGs (app data "images").
    #[cfg(test)]
    pub fn with_dir(dir: PathBuf) -> Self {
        Self {
            dir: Mutex::new(Some(dir)),
        }
    }

    pub fn none() -> Self {
        Self {
            dir: Mutex::new(None),
        }
    }

    pub fn set_dir(&self, dir: Option<PathBuf>) {
        *self.dir.lock().unwrap() = dir;
    }

    fn dir_of(&self) -> Option<PathBuf> {
        self.dir.lock().unwrap().clone()
    }

    /// Directory holding the `<hash>.png` file for an image kind.
    pub fn path(&self, file: &str) -> Option<PathBuf> {
        self.dir_of().map(|dir| dir.join(file))
    }

    /// Serialize raw RGBA bytes to `<images_dir>/<hash>.png`. Idempotent:
    /// identical pixels reuse the file (hash-addressed on disk).
    pub fn capture(&self, rgba: Vec<u8>, width: u32, height: u32) -> Option<CachedImage> {
        if rgba.is_empty() || width == 0 || height == 0 {
            return None;
        }
        let content = image_identity(&rgba);
        let file = image_file(&content);
        let dir = self.dir_of()?;
        let path = dir.join(&file);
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
            let temp = dir.join(format!("{content}.part"));
            std::fs::write(&temp, encoded).ok()?;
            std::fs::rename(&temp, &path).ok()?;
        }
        Some(CachedImage {
            content: content.clone(),
            file,
            path,
            width,
            height,
        })
    }

    /// Delete candidate files that the referenced set (file names, from both
    /// stores) does not name. A `None` referenced set deletes every candidate.
    fn release<I>(&self, candidates: I, referenced: Option<&HashSet<String>>)
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        for file in candidates {
            if let Some(r) = referenced
                && r.contains(file.as_ref())
            {
                continue;
            }
            if let Some(path) = self.path(file.as_ref()) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// Sweep the cache directory: PNG (and leftover `.part`) files that no
    /// store references (referenced file names) are removed.
    fn prune(&self, referenced: &HashSet<String>) {
        let Some(dir) = self.dir_of() else {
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
                let stem = name.trim_end_matches(".part");
                if !referenced
                    .iter()
                    .any(|r| r.trim_end_matches(".png") == stem)
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
}

// These live beside the cache because they are the disk half of every
// store mutation that can drop an image reference.

impl crate::state::AppState {
    /// Directory holding the `<hash>.png` file for an image kind.
    pub fn image_path(&self, file: &str) -> Option<PathBuf> {
        self.images.path(file)
    }

    /// Capture a new image entry: raw RGBA bytes through the image cache,
    /// hash-addressed on disk, idempotent on identical pixels.
    pub fn capture_image(&self, rgba: Vec<u8>, width: u32, height: u32) -> Option<HistoryItem> {
        let cached = self.images.capture(rgba, width, height)?;
        Some(HistoryItem {
            content: cached.content.clone(),
            kind: ItemKind::Image {
                file: cached.file.clone(),
                width: cached.width,
                height: cached.height,
            },
            path: Some(cached.path.to_string_lossy().into_owned()),
            html: None,
        })
    }

    /// The GC face the mutation step calls (commit_mutation, once per
    /// mutation): the evicted files are deleted against the live reference
    /// set. The reference walk, the release decision and the file deletion
    /// stay inside this module.
    pub(crate) fn delete_unreferenced_images(&self, candidates: Vec<String>) {
        if candidates.is_empty() {
            return;
        }
        let referenced = self.referenced_image_files();
        self.images.release(&candidates, Some(&referenced));
    }

    /// The image files both stores name: the reference set the cache GCs against.
    fn referenced_image_files(&self) -> HashSet<String> {
        crate::sync::lock(&self.history)
            .items
            .iter()
            .chain(crate::sync::lock(&self.favorites).items.iter())
            .filter_map(|i| match &i.kind {
                ItemKind::Image { file, .. } => Some(file.clone()),
                ItemKind::Text => None,
            })
            .collect()
    }

    /// The GC face the store-load path calls (once per load): orphaned
    /// cache files — entries lost, or interrupted captures — are removed.
    /// Content-hash addressing means a file is deleted only when neither
    /// history nor favorites references it; the loaded reference set is
    /// what the sweep sees. The load path only reaches this face after
    /// reading from a real store — an unavailable (shots-mode) handle
    /// skips the sweep so an empty reference set never deletes cached
    /// files their still-referenced entries keep alive.
    pub(crate) fn prune_images(&self) {
        let referenced = self.referenced_image_files();
        self.images.prune(&referenced);
    }

    /// Attach the absolute PNG path to an image item once images_dir is known.
    pub(crate) fn hydrate_image_path(&self, mut item: HistoryItem) -> HistoryItem {
        if let ItemKind::Image { file, .. } = &item.kind {
            item.path = self
                .image_path(file)
                .map(|p| p.to_string_lossy().into_owned());
        }
        item
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    use super::super::state::testutil;

    fn cache_in(label: &str) -> (ImageCache, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ripcut-imgc-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        (ImageCache::with_dir(dir.clone()), dir)
    }

    #[test]
    fn capture_writes_a_hash_addressed_png() {
        let (cache, dir) = cache_in("write");
        let img = cache.capture(testutil::fake_rgba(), 2, 2).unwrap();
        // file name = content hash + .png
        let file = match &img {
            CachedImage { file, .. } if file.ends_with(".png") => file.clone(),
            _ => unreachable!(),
        };
        // load-bearing invariant: the cache's file stem IS the content key,
        // so self-paste suppression marks and captures agree on identity
        assert_eq!(
            img.file.trim_end_matches(".png"),
            fnv1a_hex(&testutil::fake_rgba())
        );
        let path = dir.join(&file);
        assert!(path.exists());
        assert_eq!(image::open(&path).unwrap().width(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn identical_pixels_reuse_the_file() {
        let (cache, dir) = cache_in("dedupe");
        let first = cache.capture(testutil::fake_rgba(), 2, 2).unwrap();
        let again = cache.capture(testutil::fake_rgba(), 2, 2).unwrap();
        assert_eq!(first.file, again.file);
        assert_eq!(first.path, again.path);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn empty_or_degenerate_pixels_are_refused() {
        let (cache, _) = cache_in("refuse");
        assert!(cache.capture(Vec::new(), 0, 0).is_none());
        assert!(cache.capture(vec![0, 0, 0, 0], 0, 1).is_none());
    }

    #[test]
    fn release_deletes_unreferenced_files_only() {
        let (cache, dir) = cache_in("release");
        let a = cache.capture(testutil::fake_rgba(), 2, 2).unwrap();
        let b = cache
            .capture(
                testutil::fake_rgba().iter().map(|&c| c ^ 0xff).collect(),
                2,
                2,
            )
            .unwrap();
        // referenced set keeps b; a's file goes
        let referenced: HashSet<String> = HashSet::from([b.file.clone()]);
        cache.release([a.file.clone()], Some(&referenced));
        assert!(!dir.join(&a.file).exists(), "unreferenced file released");
        assert!(dir.join(&b.file).exists(), "referenced file survives");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn release_with_no_referenced_set_deletes_unconditionally() {
        // candidates already pruned of references by the caller's store walk
        let (cache, dir) = cache_in("releaseall");
        let a = cache.capture(testutil::fake_rgba(), 2, 2).unwrap();
        cache.release([a.file.clone()], None as Option<&HashSet<String>>);
        assert!(!dir.join(&a.file).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prune_removes_orphans_and_leftover_part_files() {
        let (cache, dir) = cache_in("prune");
        let a = cache.capture(testutil::fake_rgba(), 2, 2).unwrap();
        // orphan png + a leftover .part from an interrupted write
        std::fs::write(dir.join("0123456789abcdef.png"), b"not an image").unwrap();
        std::fs::write(dir.join("0123456789abcdef.part"), b"x").unwrap();
        cache.prune(&[a.file.clone()].into());
        assert!(dir.join(&a.file).exists(), "referenced png survives");
        assert!(!dir.join("0123456789abcdef.png").exists(), "orphan pruned");
        assert!(!dir.join("0123456789abcdef.part").exists(), ".part pruned");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn path_resolves_inside_the_cache_dir() {
        let (cache, dir) = cache_in("path");
        let img = cache.capture(testutil::fake_rgba(), 2, 2).unwrap();
        assert!(cache.path(&img.file).unwrap().exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
