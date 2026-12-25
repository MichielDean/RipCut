//! The client-side dictation store: the persisted record of dictation
//! takes, whose head entry is the last-dictation slot (#183, #184). This
//! slice (ticket #195) writes the head at record time; the read surface —
//! the resend hotkey and the tray entry — lands with the hotkey slice,
//! and the history panel grows the read surface on the same file.
//!
//! Load/save contract, mirroring the storefile module's shape (the full
//! load-classification machinery is deliberately not carried over — no
//! encryption, no parked locked key):
//!
//! - `load()` never fails: a corrupt or unreadable file parks to
//!   `<name>.corrupt` and the store starts empty, losing nothing that is
//!   still readable.
//! - `save()` is atomic: temp-file write + rename, `0600` on unix (same
//!   posture as the settings file — transcripts are local-only, text kept
//!   indefinitely per spec #193).

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One dictation take. `id` is a store-local counter (advisory only:
/// when a corrupt file parks to `.corrupt` and the store restarts empty,
/// later ids can repeat ids in the parked history — nothing assumes
/// uniqueness). `text` is the polished transcript; `raw` and
/// `chain` carry the server's pre-cleanup transcript and cleanup-chain
/// identity when the server supplies them (the current server contract
/// returns final text only, so both stay `None` today — the slots exist
/// so a server-side chain upgrade reaches this store without a format
/// change).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictationEntry {
    pub id: u64,
    /// Unix epoch milliseconds at record time.
    pub created_ms: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<String>,
}

pub struct DictationStore {
    path: PathBuf,
    entries: Vec<DictationEntry>,
    next_id: u64,
    loaded: bool,
}

impl DictationStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            entries: Vec::new(),
            next_id: 1,
            loaded: false,
        }
    }

    /// Reads the file lazily; a corrupt or unreadable file parks to the
    /// `.corrupt` sidecar so the user can recover the text, and the store
    /// continues empty.
    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        match fs::read(&self.path) {
            Ok(bytes) => {
                let parsed: Option<(Vec<DictationEntry>, u64)> =
                    serde_json::from_slice(&bytes).map_err(|_| ()).ok();
                match parsed {
                    Some((entries, next_id)) => {
                        self.entries = entries;
                        self.next_id = next_id;
                    }
                    None => {
                        log::warn!("dictation store corrupt or unparseable; parking to .corrupt");
                        park(&self.path);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!("dictation store unreadable: {e}"),
        }
    }

    /// Appends a take as the head: the new entry becomes the
    /// last-dictation slot. Persisted atomically before returning; an
    /// unpersisted head would make a resend hotkey re-paste a stale take
    /// after an app restart.
    pub fn record(
        &mut self,
        text: String,
        raw: Option<String>,
        chain: Option<String>,
        created_ms: u64,
    ) -> DictationEntry {
        self.ensure_loaded();
        let entry = DictationEntry {
            id: self.next_id,
            created_ms,
            text,
            raw,
            chain,
        };
        self.next_id += 1;
        self.entries.push(entry.clone());
        self.save();
        entry
    }

    /// The last-dictation slot (the head, most recent take).
    pub fn last(&mut self) -> Option<DictationEntry> {
        self.ensure_loaded();
        self.entries.last().cloned()
    }

    pub fn is_empty(&mut self) -> bool {
        self.ensure_loaded();
        self.entries.is_empty()
    }

    fn save(&self) {
        let body = match serde_json::to_vec(&(self.entries.clone(), self.next_id)) {
            Ok(body) => body,
            Err(e) => {
                log::error!("dictation store serialize failed: {e}");
                return;
            }
        };
        let tmp = tmp_path(&self.path);
        let write = fs::File::create(&tmp)
            .and_then(|mut f| {
                f.write_all(&body)?;
                f.sync_all()
            })
            .and_then(|()| set_private_mode(&tmp))
            .and_then(|()| fs::rename(&tmp, &self.path));
        if let Err(e) = write {
            let _ = fs::remove_file(&tmp);
            log::error!("dictation store save failed: {e}");
        }
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map_or_else(
        || "dictations.json".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    name.push_str(".tmp");
    let mut tmp = path.to_path_buf();
    tmp.set_file_name(name);
    tmp
}

/// Same-corrupt-sidecar posture as the storefile module's parking.
fn park(path: &Path) {
    let mut sidecar = path.to_path_buf();
    let name = sidecar
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "dictations.json".into());
    sidecar.set_file_name(format!("{name}.corrupt"));
    if let Err(e) = fs::rename(path, &sidecar) {
        log::error!("dictation store park failed: {e}");
    }
}

#[cfg(unix)]
fn set_private_mode(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_private_mode(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> DictationStore {
        DictationStore::new(dir.join("dictations.json"))
    }

    fn fresh() -> (tempfile::TempDir, DictationStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let s = store(dir.path());
        (dir, s)
    }

    #[test]
    fn empty_store_has_no_slot() {
        let (_dir, mut s) = fresh();
        assert!(s.last().is_none());
        assert!(s.is_empty());
    }

    #[test]
    fn record_makes_the_head_the_last_slot() {
        let (_dir, mut s) = fresh();
        s.record("first".into(), None, None, 100);
        s.record(
            "second".into(),
            Some("raw-b".into()),
            Some("c1".into()),
            200,
        );
        let last = s.last().expect("slot");
        assert_eq!(last.text, "second");
        assert_eq!(last.raw.as_deref(), Some("raw-b"));
        assert_eq!(last.chain.as_deref(), Some("c1"));
        assert_eq!(last.created_ms, 200);
    }

    #[test]
    fn slot_survives_reopening_the_store() {
        for round in 1..=2 {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("dictations.json");
            {
                let mut s = DictationStore::new(path.clone());
                s.record(format!("take-{round}"), None, None, 42);
            }
            let mut again = DictationStore::new(path);
            let last = again.last().expect("slot after reopen");
            assert_eq!(last.text, format!("take-{round}"));
            assert_eq!(last.created_ms, 42);
        }
    }

    #[test]
    fn corrupt_file_parks_and_the_store_starts_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        fs::write(&path, b"{not json").expect("seed corrupt file");
        let mut s = DictationStore::new(path.clone());
        assert!(s.last().is_none());
        assert!(!path.exists(), "corrupt file parked out of the way");
        assert!(dir.path().join("dictations.json.corrupt").exists());
        // and a later record rewrites a healthy file over the empty start
        s.record("after".into(), None, None, 1);
        let mut reopen = DictationStore::new(path);
        assert_eq!(reopen.last().expect("slot").text, "after");
    }

    #[test]
    fn unix_store_file_is_private() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("dictations.json");
            let mut s = DictationStore::new(path.clone());
            s.record("private".into(), None, None, 1);
            let mode = fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "store file must be 0600");
        }
        #[cfg(not(unix))]
        {
            // nothing to assert; the mode helper is a no-op off unix
        }
    }

    #[test]
    fn tmp_sidecar_is_cleaned_after_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let mut s = DictationStore::new(path.clone());
        s.record("clean".into(), None, None, 1);
        assert!(path.exists());
        assert!(!dir.path().join("dictations.json.tmp").exists());
    }
}
