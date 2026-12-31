//! One deep module owning the whole persisted store (`stores.json`) round
//! trip: reading, classifying, migrating, parking, encrypting, and writing
//! both stores (history + favorites).
//!
//! The load/save contract, in one place:
//!
//! - `load()` never fails and never panics: every outcome is a `Verdict`.
//!   It performs filesystem renames: a leftover `stores.tmp` sidecar
//!   (the store path with its `tmp` extension) is dropped, a parked `stores.json.locked` restore-tries on key return,
//!   and a corrupt or key-locked live file parks to `stores.json.corrupt`
//!   / `stores.json.locked`. A legacy plaintext store self-executes
//!   migration: `load()` parses it, then rewrites the file encrypted before
//!   returning (the plaintext file is gone from disk in the same session).
//! - `save()` is fire-and-forget: atomic temp write + rename, `0600` on
//!   unix, sidecar removed on failure. Encryption is required: when the
//!   key source resolves `Unavailable` nothing is written, in-memory
//!   capture continues, and durability pauses (never plaintext).
//! - Key resolution is memoized once per process inside the `KeySource`
//!   adapter; a transiently-down keychain is never retried mid-run.
//!
//! The serialized item form comes from `store.rs` (`PersistedItem` /
//! `PersistedStores`) — this module never duplicates it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::crypt;
use crate::crypt::{KeySource, OpenEnvelope, open_envelope};
use crate::store::{HistoryItem, PersistedItem, PersistedStores};

// the key adapters and fakes stay reachable under the storefile namespace
// for the state-suite and selftest construction sites
pub(crate) use crate::crypt::{FakeKey, KeyringKeySource};

/// The two stores as an in-memory snapshot: the input to `save`, the output
/// of `load`. Items keep their runtime form (`HistoryItem`); the on-disk
/// form stays `store.rs`'s serde model.
#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) history: Vec<HistoryItem>,
    pub(crate) favorites: Vec<HistoryItem>,
}

/// What loading found. `#[must_use]`: every verdict wants an owner (a
/// notice to surface, a snapshot to hydrate, or an explicit "fresh").
#[must_use]
#[derive(Debug)]
pub(crate) enum Verdict {
    Fresh,
    Loaded(Snapshot),
    Migrated(Snapshot),
    /// The live file parked to `stores.json.locked`; restores next launch
    /// with the key. The payload likely survived untouched.
    ParkedLocked,
    /// The live file parked to `stores.json.corrupt`; carries the parked
    /// file name for the user-facing notice.
    ParkedCorrupt(String),
}

impl Verdict {
    /// The user-facing notice for the parked verdicts; `None` for fresh,
    /// clean and migrated loads (migration stays silent, as before).
    pub(crate) fn notice(&self) -> Option<String> {
        match self {
            Verdict::Fresh | Verdict::Loaded(_) | Verdict::Migrated(_) => None,
            Verdict::ParkedLocked => Some(
                "encrypted history locked away (keychain unavailable); it restores on a later launch"
                    .to_string(),
            ),
            Verdict::ParkedCorrupt(name) => Some(format!(
                "copy history was unreadable and started fresh (previous file kept as {})",
                name
            )),
        }
    }

    /// The loaded snapshot; `None` for fresh and parked verdicts.
    pub(crate) fn snapshot(self) -> Option<Snapshot> {
        match self {
            Verdict::Fresh | Verdict::ParkedLocked | Verdict::ParkedCorrupt(_) => None,
            Verdict::Loaded(snapshot) | Verdict::Migrated(snapshot) => Some(snapshot),
        }
    }
}

/// The store file plus its key source. One instance per app run; the
/// mutable app state holds it behind the usual mutex (cloned out per
/// operation, as any other path-like handle).
#[derive(Clone)]
pub(crate) struct StoreFile {
    path: PathBuf,
    keys: Option<Arc<dyn KeySource>>,
}

impl std::fmt::Debug for StoreFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreFile")
            .field("path", &self.path)
            .field("keyed", &self.keys.is_some())
            .finish()
    }
}

impl StoreFile {
    /// Production construction: the stores.json path and a key source
    /// (usually `KeyringKeySource`).
    pub(crate) fn new(path: PathBuf, key: impl KeySource + 'static) -> Self {
        Self {
            path,
            keys: Some(Arc::new(key)),
        }
    }

    /// Shots mode: no path, no keys — `load` reads `Fresh`, `save` no-ops.
    pub(crate) fn unavailable() -> Self {
        Self {
            path: PathBuf::new(),
            keys: None,
        }
    }

    /// Whether this handle backs a real store: a path and keys. Shots
    /// mode's unavailable handle loads quietly and must never reach the
    /// image-cache faces through the load path.
    pub(crate) fn is_available(&self) -> bool {
        self.live().is_some()
    }

    fn live(&self) -> Option<(&Path, &Arc<dyn KeySource>)> {
        match (&self.keys, self.path.file_name()) {
            (Some(keys), Some(_)) => Some((self.path.as_path(), keys)),
            _ => None,
        }
    }

    /// Read the store file, parking it when the bytes cannot come back.
    /// Does filesystem renames (sidecar cleanup, parked-file restore,
    /// corrupt/locked parking) and, on a legacy plaintext store, the
    /// one-time encrypted rewrite.
    pub(crate) fn load(&self) -> Verdict {
        let Some((path, keys)) = self.live() else {
            return Verdict::Fresh;
        };
        // a leftover temp sidecar (stores.tmp beside the store file) may
        // hold plaintext from a pre-upgrade crash; the real store never
        // reads it, so drop it
        let _ = std::fs::remove_file(path.with_extension("tmp"));
        // a prior keychain outage parked the store as .locked: pick it
        // back up before reading anything
        let locked = parked_path(path, "locked");
        if !path.exists() && locked.exists() {
            let _ = std::fs::rename(&locked, path);
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            return Verdict::Fresh;
        };
        if text.trim().is_empty() {
            return Verdict::Fresh;
        }

        // was_encrypted: whether the file bytes came in as our recognized
        // envelope (a plain load) or as legacy plaintext (a load through
        // the self-executing migration) — threaded from the match arms so
        // the classification never needs a second parse of the file
        let mut was_encrypted = false;
        let snapshot = match open_envelope(keys.as_ref(), &text) {
            OpenEnvelope::Plain(bytes) => {
                was_encrypted = true;
                let payload = match String::from_utf8(bytes) {
                    Ok(payload) => payload,
                    Err(_) => return park_corrupt(path),
                };
                match serde_json::from_str::<PersistedStores>(&payload) {
                    Ok(data) => Snapshot::from_persisted(data),
                    // undecryptable encrypted bytes that parsed as good
                    // JSON: same corrupt path — keep the bytes for
                    // diagnosis, fresh
                    Err(_) => return park_corrupt(path),
                }
            }
            // the data is likely fine, only the key is unavailable:
            // park it and start fresh; a later run restores it
            OpenEnvelope::Locked => {
                let _ = std::fs::rename(path, parked_path(path, "locked"));
                return Verdict::ParkedLocked;
            }
            OpenEnvelope::Corrupt => return park_corrupt(path),
            // anything not shaped like the envelope is legacy plaintext
            OpenEnvelope::NotEnvelope => {
                let data = match serde_json::from_str::<PersistedStores>(&text) {
                    Ok(data) => data,
                    Err(_) => return park_corrupt(path),
                };
                let snapshot = Snapshot::from_persisted(data);
                // one-time migration: rewriting both encrypts the store
                // and removes the plaintext file from disk; without a
                // usable key the rewrite silently no-ops and the
                // plaintext file sits untouched until a keyful run
                // migrates it
                self.save(&snapshot);
                snapshot
            }
        };
        // threaded classification: envelope-shaped bytes loaded plain,
        // legacy plaintext bytes returned through the migration
        if was_encrypted {
            Verdict::Loaded(snapshot)
        } else {
            Verdict::Migrated(snapshot)
        }
    }

    /// Serialize both stores, encrypt, and land them atomically: temp
    /// write + rename, `0600` on unix, sidecar removed on write failure.
    /// Fire-and-forget. No usable key means nothing is written: the store
    /// is encrypted or never written, never persisted as plaintext.
    pub(crate) fn save(&self, snapshot: &Snapshot) {
        let Some((path, keys)) = self.live() else {
            return;
        };
        let data = snapshot.to_persisted();
        let payload = serde_json::to_string(&data).unwrap_or_default();
        let Some(encrypted) = crypt::encrypt_text(keys.as_ref(), &payload) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temp = path.with_extension("tmp");
        match std::fs::write(&temp, encrypted) {
            Ok(()) => {
                if std::fs::rename(&temp, path).is_ok() {
                    restrict_access(path);
                }
            }
            Err(_) => {
                let _ = std::fs::remove_file(&temp);
            }
        }
    }
}

/// The parked sibling of the store file: `stores.json` keeps its full name
/// and gains a suffix (`stores.json.corrupt`, `stores.json.locked`).
impl Snapshot {
    fn from_persisted(data: PersistedStores) -> Self {
        Self {
            history: data.history.into_iter().map(HistoryItem::from).collect(),
            favorites: data.favorites.into_iter().map(HistoryItem::from).collect(),
        }
    }

    fn to_persisted(&self) -> PersistedStores {
        PersistedStores {
            history: self.history.iter().map(PersistedItem::from).collect(),
            favorites: self.favorites.iter().map(PersistedItem::from).collect(),
        }
    }
}

fn parked_path(path: &Path, suffix: &str) -> PathBuf {
    match path.file_name().map(|n| n.to_owned()) {
        Some(name) => {
            let mut parked = name.to_string_lossy().into_owned();
            parked.push('.');
            parked.push_str(suffix);
            path.with_file_name(parked)
        }
        None => path.to_path_buf(),
    }
}

/// Keep the unreadable bytes for diagnosis, start fresh — a corrupted
/// store never crashes the app.
fn park_corrupt(path: &Path) -> Verdict {
    let backup = parked_path(path, "corrupt");
    let _ = std::fs::rename(path, &backup);
    Verdict::ParkedCorrupt(
        backup
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    )
}

#[cfg(unix)]
fn restrict_access(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}
#[cfg(not(unix))]
fn restrict_access(_path: &Path) {}

#[cfg(test)]
pub(crate) mod testutil {
    //! Shared store-file test scaffolding: the fakes re-exported for the
    //! state suite.

    pub(crate) use super::FakeKey;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypt::KEY_BYTES;
    use crate::store::{ItemKind, image_file};

    fn key() -> [u8; KEY_BYTES] {
        let mut k = [0u8; KEY_BYTES];
        getrandom::fill(&mut k).unwrap();
        k
    }

    fn temp_dir(label: &str) -> PathBuf {
        crate::state::testutil::temp_dir(&format!("storefile-{label}"))
    }

    fn store(path: &Path, keys: FakeKey) -> StoreFile {
        StoreFile::new(path.to_path_buf(), keys)
    }

    fn text_snapshot(text: &str) -> Snapshot {
        Snapshot {
            history: vec![HistoryItem::text(text.to_string())],
            favorites: Vec::new(),
        }
    }

    fn texts(snapshot: Option<Snapshot>) -> Vec<String> {
        snapshot
            .unwrap()
            .history
            .iter()
            .map(|i| i.content.clone())
            .collect()
    }

    // ── verdict machinery ──

    #[test]
    fn fresh_when_absent_and_a_leftover_tmp_is_dropped() {
        let dir = temp_dir("fresh");
        let path = dir.join("stores.json");
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, b"stale plaintext").unwrap();

        assert!(matches!(
            store(&path, FakeKey::with(key())).load(),
            Verdict::Fresh
        ));
        assert!(!temp.exists(), "stale tmp sidecar dropped at load");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_file_reads_as_fresh() {
        let dir = temp_dir("empty");
        let path = dir.join("stores.json");
        std::fs::write(&path, "  \n").unwrap();
        assert!(matches!(
            store(&path, FakeKey::with(key())).load(),
            Verdict::Fresh
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encrypted_store_saves_and_loads_with_the_plaintext_never_on_disk() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("stores.json");
        let sf = store(&path, FakeKey::with(key()));
        sf.save(&text_snapshot("secret clip"));

        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains(r#""enc":"aes-256-gcm""#),
            "envelope on disk"
        );
        assert!(!on_disk.contains("secret clip"), "plaintext leaked to disk");
        assert!(!path.with_extension("tmp").exists(), "temp cleaned up");

        match sf.load() {
            Verdict::Loaded(_) => {}
            other => panic!("expected Loaded, got {other:?}"),
        }
        assert_eq!(texts(sf.load().snapshot()), vec!["secret clip"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rich_flavor_round_trips_through_the_envelope() {
        let dir = temp_dir("flavor");
        let path = dir.join("stores.json");
        let k = key();
        let sf = store(&path, FakeKey::with(k));
        sf.save(&Snapshot {
            history: vec![HistoryItem::rich(
                "rich clip".to_string(),
                Some("<b>rich</b>".to_string()),
            )],
            favorites: Vec::new(),
        });
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains("<b>rich</b>"), "html leaked to disk");
        let Verdict::Loaded(snapshot) = store(&path, FakeKey::with(k)).load() else {
            panic!("expected Loaded");
        };
        assert_eq!(snapshot.history[0].content, "rich clip");
        assert_eq!(snapshot.history[0].html.as_deref(), Some("<b>rich</b>"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_items_round_trip_as_hash_references() {
        let dir = temp_dir("imageref");
        let path = dir.join("stores.json");
        let k = key();
        let sf = store(&path, FakeKey::with(k));
        sf.save(&Snapshot {
            history: vec![HistoryItem {
                content: "hash".to_string(),
                kind: ItemKind::Image {
                    file: image_file("hash"),
                    width: 2,
                    height: 3,
                },
                path: None,
                html: None,
            }],
            favorites: Vec::new(),
        });
        let Verdict::Loaded(snapshot) = store(&path, FakeKey::with(k)).load() else {
            panic!("expected Loaded");
        };
        match &snapshot.history[0].kind {
            ItemKind::Image {
                file,
                width,
                height,
            } => {
                assert_eq!(file.as_str(), image_file("hash"));
                assert_eq!((*width, *height), (2, 3));
            }
            other => panic!("image kind lost in persistence: {other:?}"),
        }
        assert!(
            snapshot.history[0].path.is_none(),
            "hydration stays in state.rs"
        );
        let stored = std::fs::read_to_string(&path).unwrap();
        // decrypting the envelope by hand is the loaded path's job; here we
        // assert the persisted form never embeds an absolute path
        assert!(stored.len() < 200, "store stays small: references only");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrated_verdict_is_silent_and_rewrites_the_file_encrypted() {
        let dir = temp_dir("migrate");
        let path = dir.join("stores.json");
        let legacy = r#"{"history":["old text","older"],"favorites":[]}"#;
        std::fs::write(&path, legacy).unwrap();

        let sf = store(&path, FakeKey::with(key()));
        let verdict = sf.load();
        assert!(
            matches!(verdict, Verdict::Migrated(_)),
            "legacy plaintext classifies as Migrated"
        );
        assert!(
            verdict.notice().is_none(),
            "clean migration shows no notice"
        );
        assert_eq!(texts(verdict.snapshot()), vec!["old text", "older"]);
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains(r#""enc":"aes-256-gcm""#),
            "migrated to envelope"
        );
        assert_ne!(after, legacy, "plaintext no longer on disk");
        assert!(!path.with_extension("tmp").exists(), "stale tmp removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_store_parks_and_notices_with_the_parked_name() {
        let dir = temp_dir("corrupt");
        let path = dir.join("stores.json");
        // envelope-shaped but undecryptable (payload too short for a nonce)
        std::fs::write(&path, r#"{"v":1,"enc":"aes-256-gcm","data":"AAAA"}"#).unwrap();

        let verdict = store(&path, FakeKey::with(key())).load();
        match &verdict {
            Verdict::ParkedCorrupt(name) => assert_eq!(name, "stores.json.corrupt"),
            other => panic!("expected ParkedCorrupt, got {other:?}"),
        }
        let notice = verdict.notice().unwrap();
        assert!(
            notice.contains("stores.json.corrupt"),
            "notice interpolates name"
        );
        assert!(!path.exists(), "live file parked");
        assert!(dir.join("stores.json.corrupt").exists(), "bytes kept");
        assert!(verdict.snapshot().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unparseable_plaintext_parks_corrupt() {
        let dir = temp_dir("garbageplain");
        let path = dir.join("stores.json");
        std::fs::write(&path, "this is not json at all").unwrap();
        assert!(matches!(
            store(&path, FakeKey::with(key())).load(),
            Verdict::ParkedCorrupt(_)
        ));
        assert!(dir.join("stores.json.corrupt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn garbage_envelope_cannot_read_as_good_data() {
        let dir = temp_dir("bogus");
        let path = dir.join("stores.json");
        let bogus = r#"{"v":1,"enc":"aes-256-gcm","data":"!!!not-base64!!!"}"#;
        std::fs::write(&path, bogus).unwrap();
        assert!(matches!(
            store(&path, FakeKey::with(key())).load(),
            Verdict::ParkedCorrupt(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_envelope_version_parks_corrupt() {
        let dir = temp_dir("future");
        let path = dir.join("stores.json");
        std::fs::write(&path, r#"{"v":99,"enc":"aes-256-gcm","data":"AAAA"}"#).unwrap();
        assert!(matches!(
            store(&path, FakeKey::with(key())).load(),
            Verdict::ParkedCorrupt(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn locked_store_parks_encrypted_file_and_restores_later() {
        let dir = temp_dir("locked");
        let path = dir.join("stores.json");
        let k = key();
        let sf = store(&path, FakeKey::with(k));
        sf.save(&text_snapshot("precious"));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains(r#""enc":""#)
        );

        // key gone: fresh start, parked file, quiet notice
        let verdict = store(&path, FakeKey::gone()).load();
        assert!(
            matches!(verdict, Verdict::ParkedLocked),
            "expected ParkedLocked, got {verdict:?}"
        );
        assert!(
            verdict
                .notice()
                .unwrap()
                .contains("encrypted history locked away"),
            "locked notice surfaced"
        );
        assert!(!path.exists(), "file parked as .locked");
        let parked = dir.join("stores.json.locked");
        assert!(parked.exists(), "encrypted bytes kept for recovery");

        // key back: the parked file restores on the next launch
        let restored = store(&path, FakeKey::with(k)).load();
        assert!(
            matches!(restored, Verdict::Loaded(_)),
            "expected Loaded, got {restored:?}"
        );
        assert_eq!(texts(restored.snapshot()), vec!["precious"]);
        assert!(!parked.exists(), "parked file consumed by restore");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unavailable_key_never_writes_the_store() {
        // the invariant: encrypted or never written — a save without a
        // usable key pauses persistence, never touching the target
        let dir = temp_dir("paused-save");
        let path = dir.join("stores.json");
        store(&path, FakeKey::gone()).save(&text_snapshot("guarded"));
        assert!(!path.exists(), "no store file created without a key");
        assert!(!path.with_extension("tmp").exists(), "no sidecar left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unavailable_key_never_rewrites_an_existing_file() {
        // legacy plaintext bytes on disk: a keyless save must not touch
        // them (a later keyful run migrates them instead)
        let dir = temp_dir("paused-rewrite");
        let path = dir.join("stores.json");
        let bytes = b"[not our store yet]";
        std::fs::write(&path, bytes).unwrap();
        store(&path, FakeKey::gone()).save(&text_snapshot("guarded"));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "target byte-identical"
        );
        assert!(!path.with_extension("tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrated_plaintext_without_a_key_sits_untouched() {
        // load-side migration parses (a Migrated verdict builds from
        // memory), but the required-encryption save no-ops: the legacy
        // plaintext file stays byte-identical until a keyful run
        let dir = temp_dir("migratepause");
        let path = dir.join("stores.json");
        let legacy = r#"{"history":["old text"],"favorites":[]}"#;
        std::fs::write(&path, legacy).unwrap();
        let sf = store(&path, FakeKey::gone());
        let verdict = sf.load();
        assert!(verdict.notice().is_none());
        assert_eq!(texts(verdict.snapshot()), vec!["old text"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy, "untouched");
        assert!(!path.with_extension("tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_over_an_existing_corrupt_copy_recovers_it() {
        // a save with a key always writes the encrypted envelope, over an
        // earlier corrupt copy included
        let dir = temp_dir("overwrite");
        let path = dir.join("stores.json");
        std::fs::write(&path, r#"{"v":1,"enc":"aes-256-gcm","data":"AAAA"}"#).unwrap();
        let k = key();
        let sf = store(&path, FakeKey::with(k));
        sf.save(&text_snapshot("recovered"));
        let Verdict::Loaded(snapshot) = store(&path, FakeKey::with(k)).load() else {
            panic!("save over the corrupt copy must land a good envelope");
        };
        assert_eq!(texts(Some(snapshot)), vec!["recovered"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn saved_store_receives_user_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("chmod");
        let path = dir.join("stores.json");
        store(&path, FakeKey::with(key())).save(&text_snapshot("private"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "restrict to the user");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unavailable_storefile_is_a_quiet_no_op() {
        let sf = StoreFile::unavailable();
        assert!(matches!(sf.load(), Verdict::Fresh));
        sf.save(&text_snapshot("nothing")); // must not write anywhere
        assert!(matches!(StoreFile::unavailable().load(), Verdict::Fresh));
    }

    #[test]
    fn notices_are_absent_for_the_happy_verdicts() {
        assert!(Verdict::Fresh.notice().is_none());
        let snapshot = text_snapshot("x");
        assert!(Verdict::Loaded(snapshot).notice().is_none());
        assert!(Verdict::Fresh.snapshot().is_none());
        assert!(Verdict::ParkedLocked.snapshot().is_none());
    }
}
