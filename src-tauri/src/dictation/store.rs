//! The client-side dictation store: the persisted record of dictation
//! takes, whose head entry is the last-dictation slot (#183, #184). This
//! slice (ticket #195) writes the head at record time; the read surface —
//! the resend hotkey and the tray entry — lands with the hotkey slice,
//! and the history panel grows the read surface on the same file.
//!
//! Load/save contract, mirroring the storefile module's shape through the
//! same shared crypto (`crate::crypt`): AES-256-GCM keyed by the OS
//! keychain, the invariant across both stores being encrypted-or-never-
//! written (no usable key means persistence pauses, in-memory capture
//! continues, and a file locked away under `<name>.locked` restores on a
//! later keyful launch):
//!
//! - `load()` never fails: a corrupt or unreadable file parks to
//!   `<name>.corrupt` and the store starts empty, losing nothing that is
//!   still readable. A legacy plaintext file (pre-encryption installs)
//!   self-executes migration: the entries are read, the file — and every
//!   plain-text WAV beside it — is rewritten encrypted before the load
//!   returns. A keyless load of an encrypted file parks to
//!   `<name>.locked` (the payload likely survived untouched).
//! - `save()` is atomic: temp-file write + rename, `0600` on unix, and
//!   requires the key: nothing is written without one (never plaintext).
//!
//! Retention (#199): the take's WAV lives beside the store in
//! `<name>.audio/`, kept 30 days and pruned by a pass that runs on load
//! and after every save. Text and metadata survive indefinitely. The
//! prune deletes only audio whose entries are already committed: the
//! entries list is updated and saved first, files deleted after — a crash
//! in between leaves an orphan file the next load's sweep removes, never
//! a dangling reference treated as live.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::crypt::{self, FakeKey, KeySource, KeyringKeySource, OpenEnvelope};

/// Audio retention window: 30 days, in milliseconds. An audio file whose
/// entry is strictly older than this is deleted; exactly 30 days is kept
/// (the next pass handles it).
pub const AUDIO_RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// One dictation take. `id` is a store-local counter (advisory only:
/// when a corrupt file parks to `.corrupt` and the store restarts empty,
/// later ids can repeat ids in the parked history — nothing assumes
/// uniqueness). `text` is the polished transcript; `raw` and
/// `chain` carry the pre-cleanup transcript and the cleanup-chain
/// identity when the caller supplies them. `text`/`raw` split at the
/// cleanup pass: a configured client-side cleanup stores its input as
/// `raw` (the server contract returns final text only, so without
/// cleanup `raw` stays `None` — the slot predates that and a
/// server-side chain upgrade would reach this store without a format
/// change). `chain` carries what exists today: the gate outcome, the
/// cleanup leg, and the upload timing as a `pipeline:`-prefixed
/// receipt.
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
    /// The trace id this entry's text was produced under: the client-side
    /// half of the `X-Flow-Id` contract — the transport sends it on every
    /// transcribe request, the server chain stamps it through every stage
    /// (stt -> proxy -> llama), so `ripcut-trace --flow <id>` joins one
    /// dictation end to end. A redo replaces the id with its own run's.
    /// None on entries predating the contract or text-only records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    /// Audio reference: the WAV file name inside the audio dir
    /// (`<store-name>.audio/`), present for takes whose audio was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    /// A discarded take (cancelled via the discard gesture, or a
    /// failed/empty capture). The panel's Show-Discarded read (`#200`)
    /// picks these out; the default history read skips them. `text` is
    /// empty for these entries.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discarded: bool,
    /// Why the take was discarded (the capture error or the discard
    /// reason), present only on discarded entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A take to record: the polished text plus everything the capture leg
/// had in hand at stop time — the encoded 16 kHz WAV (`wav`), the take's
/// duration in ms, and the pipeline receipt for the chain slot.
#[derive(Debug, Clone, Default)]
pub struct TakeRecord {
    pub text: String,
    pub raw: Option<String>,
    pub chain: Option<String>,
    /// The trace id the upload ran under (see `DictationEntry::flow`).
    pub flow: Option<String>,
    pub created_ms: u64,
    /// Take duration in milliseconds, kept as recorded — every take
    /// lands, however short.
    pub duration_ms: u64,
    /// The take's own WAV (16 kHz mono PCM16), stored in the audio dir
    /// and referenced by `entry.audio`.
    pub wav: Option<Vec<u8>>,
    pub discarded: bool,
    pub note: Option<String>,
}

/// Why `saved_audio` refuses a read — the distinction the Re-transcribe
/// surface reports visibly (#200): no such entry, the entry carries no
/// saved audio (expired in the 30-day window or a text-only take), the
/// file vanished between the load's existence check and this read (the
/// toctou case; the dead ref is dropped so the next reader hears it), or
/// the audio is present but unreadable right now — the keychain is away
/// (an envelope awaiting its key) or the plaintext-wrap rewrite hit a
/// transient I/O error; the reference stays and a later read retries.
#[derive(Debug, PartialEq, Eq)]
pub enum AudioRefusal {
    NoEntry(u64),
    NoAudio(u64),
    FileGone(u64),
    Locked(u64, String),
}

impl std::fmt::Display for AudioRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoEntry(id) => write!(f, "entry {id} not found"),
            Self::NoAudio(id) => {
                write!(f, "entry {id} has no saved audio (expired or text-only)")
            }
            Self::FileGone(id) => write!(f, "entry {id}'s audio file is gone"),
            Self::Locked(id, reason) => write!(
                f,
                "entry {id}'s audio is unreadable right now ({reason}); the entry's audio reference stays"
            ),
        }
    }
}

pub struct DictationStore {
    path: PathBuf,
    audio_dir: PathBuf,
    /// The key source every write and read resolves through: required —
    /// a store without a key persists nothing (encrypted or never
    /// written, the same invariant as the clipboard store).
    keys: Arc<dyn KeySource>,
    entries: Vec<DictationEntry>,
    next_id: u64,
    loaded: bool,
    /// The clock the retention passes read (injectable for tests: the
    /// boundary of 30 days is otherwise racy against the real clock).
    now: std::sync::Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl DictationStore {
    /// Production construction: the OS keychain (the same
    /// `ripcut`/`stores-key` entry the clipboard store uses).
    pub fn new(path: PathBuf) -> Self {
        Self::with_keys(path, Arc::new(KeyringKeySource::new()))
    }

    /// Test and selftest construction: a deterministic fake key derived
    /// from the path, so separate instances over one file agree on the
    /// key by construction — the persistence behavior (envelope on disk,
    /// migration, pause) is exactly the production one.
    pub fn for_tests(path: PathBuf) -> Self {
        Self::with_keys(
            path.clone(),
            Arc::new(FakeKey::with(FakeKey::derived_from(
                path.to_string_lossy().as_ref(),
            ))),
        )
    }

    /// The store over an explicit key source (the locked- and
    /// pause-behavior tests inject a keyless fake).
    pub(crate) fn with_keys(path: PathBuf, keys: Arc<dyn KeySource>) -> Self {
        Self::with_keys_and_clock(path, keys, std::sync::Arc::new(now_ms))
    }

    /// A store over an explicit key source and an injected clock: every
    /// retention decision (the load-time pass, the post-record pass, and
    /// `prune_audio` callers that pass its result) stays honest against a
    /// fixed now.
    pub(crate) fn with_keys_and_clock(
        path: PathBuf,
        keys: Arc<dyn KeySource>,
        now: std::sync::Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        let audio_dir = audio_dir_for(&path);
        Self {
            path,
            audio_dir,
            keys,
            entries: Vec::new(),
            next_id: 1,
            loaded: false,
            now,
        }
    }

    fn now_at(&self) -> u64 {
        (self.now)()
    }

    /// Reads the file lazily through the envelope; a corrupt or undecryptable
    /// file parks to the `.corrupt` sidecar and the store continues empty;
    /// a well-shaped encrypted file met without a key parks to `.locked`
    /// (it restores on a later keyful run). A legacy plaintext file is
    /// migrated in the same call: entries are kept and the store — plus
    /// every plaintext WAV its entries reference — is rewritten encrypted
    /// at once, so the plaintext never outlives the first load. A healthy
    /// load runs the retention pass (#199): expired audio files go,
    /// entries and text stay.
    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        // a prior keychain outage parked the store as .locked: pick it
        // back up before reading anything; a leftover temp sidecar (the
        // store path with its `.tmp` suffix, a crash mid-save) never
        // reads, so drop it — same posture as the storefile module
        if !self.path.exists() {
            let locked = parked_path(&self.path, "locked");
            if locked.exists() {
                let _ = fs::rename(&locked, &self.path);
            }
        }
        let _ = fs::remove_file(tmp_path(&self.path));
        let text = match fs::read_to_string(&self.path) {
            Ok(text) if !text.trim().is_empty() => text,
            Ok(_) => return, // an empty file is simply a fresh store
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                log::warn!("dictation store unreadable: {e}");
                return;
            }
        };
        // matched outside the read above: the load classification and any
        // migration happen on the read text, then retention runs once
        let mut migrated = false;
        match crypt::open_envelope(self.keys.as_ref(), &text) {
            OpenEnvelope::Plain(bytes) => {
                let parsed: Option<(Vec<DictationEntry>, u64)> =
                    serde_json::from_slice(&bytes).ok();
                match parsed {
                    Some((entries, next_id)) => {
                        self.entries = entries;
                        self.next_id = next_id;
                    }
                    None => {
                        log::warn!("dictation store corrupt or unparseable; parking to .corrupt");
                        park(&self.path);
                        return;
                    }
                }
            }
            OpenEnvelope::Locked => {
                let locked = parked_path(&self.path, "locked");
                if let Err(e) = fs::rename(&self.path, &locked) {
                    log::error!("dictation store lock parking failed: {e}");
                }
                return;
            }
            OpenEnvelope::Corrupt => {
                log::warn!("dictation store undecryptable; parking to .corrupt");
                park(&self.path);
                return;
            }
            // legacy plaintext from a pre-encryption install: keep the
            // entries and mark the store for the one-time encrypted
            // rewrite (the parse failure parks, like the plaintext-JSON
            // path always has)
            OpenEnvelope::NotEnvelope => {
                let parsed: Option<(Vec<DictationEntry>, u64)> = serde_json::from_str(&text).ok();
                match parsed {
                    Some((entries, next_id)) => {
                        self.entries = entries;
                        self.next_id = next_id;
                        migrated = true;
                    }
                    None => {
                        log::warn!("dictation store corrupt or unparseable; parking to .corrupt");
                        park(&self.path);
                        return;
                    }
                }
            }
        }
        // a reference whose file is gone (a manual delete, a backup
        // restore) is a ghost: drop it on load so Re-transcribe-style
        // consumers never click a dead ref; the orphaned name then falls
        // to the sweep
        let mut dropped = 0usize;
        for entry in &mut self.entries {
            if let Some(name) = &entry.audio
                && !self.audio_dir.join(name).exists()
            {
                entry.audio = None;
                dropped += 1;
            }
        }
        if dropped > 0 {
            log::warn!("dictation store: dropped {dropped} dangling audio references");
        }
        if migrated {
            // the plaintext WAVs referenced by the migrated entries go
            // through the same wrap: their bytes are read as the legacy
            // plain audio and rewritten as envelopes, then the store file
            // itself is rewritten in one save. A keyless run parses the
            // plaintext entries but skips both rewrites (save is a
            // no-op): the file keeps its references until a keyful run
            // migrates, while prune may still clear expired wavs — an
            // expiry the next load would drop anyway.
            self.migrate_plain_audio();
            self.save();
        }
        self.prune_audio(self.now_at());
    }

    /// The migration-time wrap of a pre-encryption install's audio
    /// (`saved_audio`'s lazy wrap keeps any file this pass misses from
    /// ever serving plaintext bytes): an entry-ref file that does not
    /// parse as one of our envelopes is read as the legacy plain WAV and
    /// rewritten as an envelope.
    fn migrate_plain_audio(&mut self) {
        for entry in &mut self.entries {
            let Some(name) = entry.audio.clone() else {
                continue;
            };
            let path = self.audio_dir.join(&name);
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(_) => continue, // the ghost-ref pass above already handled it
            };
            // an artifact already in the envelope shape is a sealed wav
            // (a partial migration): skip the wrap, never double-seal
            let is_envelope = std::str::from_utf8(&bytes)
                .ok()
                .map(|t| crypt::open_envelope(self.keys.as_ref(), t))
                .is_some_and(|o| !matches!(o, OpenEnvelope::NotEnvelope));
            if is_envelope {
                continue;
            }
            if let Some(envelope) = crypt::encrypt_bytes(self.keys.as_ref(), &bytes) {
                let wrapped = write_audio_bytes(&self.audio_dir, &name, envelope.as_bytes());
                if wrapped.is_err() {
                    log::warn!("dictation audio migration rewrite failed for {name}");
                }
            }
        }
    }

    /// Appends a take as the head: the new entry becomes the
    /// last-dictation slot. Persisted atomically before returning; an
    /// unpersisted head would make a resend hotkey re-paste a stale take
    /// after an app restart. Every take is stored, however short.
    pub fn record_take(&mut self, take: TakeRecord) -> Option<DictationEntry> {
        self.ensure_loaded();
        let mut entry = DictationEntry {
            id: self.next_id,
            created_ms: take.created_ms,
            text: take.text,
            raw: take.raw,
            chain: take.chain,
            flow: take.flow,
            audio: None,
            discarded: take.discarded,
            note: take.note,
        };
        self.next_id += 1;
        if let Some(wav) = take.wav {
            entry.audio = self.write_audio(entry.id, entry.created_ms, &wav);
        }
        self.entries.push(entry.clone());
        self.save();
        self.prune_audio(self.now_at());
        Some(entry)
    }

    /// Writes the take's WAV into the audio dir under its own name,
    /// encrypted (envelope JSON, `crypt::encrypt_bytes`) and atomic
    /// (temp + rename) like the store file so no half-written wav ever
    /// sits under a committed entry's reference — and no plaintext wav
    /// ever lands at all. A key unavailable resolves to no reference:
    /// encrypted or never written.
    fn write_audio(&self, id: u64, created_ms: u64, wav: &[u8]) -> Option<String> {
        let name = format!("dictation-{id}-{created_ms}.wav");
        // persistence pause: no usable key means the in-memory take
        // continues and nothing lands on disk (`?` returns None here)
        let envelope = crypt::encrypt_bytes(self.keys.as_ref(), wav)?;
        match write_audio_bytes(&self.audio_dir, &name, envelope.as_bytes()) {
            Ok(()) => Some(name),
            Err(e) => {
                log::error!("dictation audio save failed: {e}");
                None
            }
        }
    }

    /// The retention pass (#199): clears `entry.audio` and deletes the
    /// file for every entry strictly older than the 30-day window, sweeps
    /// unreferenced audio files older than the window (crash orphans), and
    /// saves. Crash-safe by order: entries are saved with the audio slot
    /// cleared BEFORE any file is removed — a crash in between leaves an
    /// orphan (cleaned on a later load), never a dangling live reference.
    /// Never runs mid-save: callers invoke it from the same thread that
    /// saves, after `save()` returns.
    pub fn prune_audio(&mut self, now_ms: u64) -> usize {
        self.ensure_loaded();
        // set-backed: the entry-clear loop and the orphan sweep can name
        // the same file (a freshly-cleared ref leaves the file
        // unreferenced) — one deletion, one count, one log line
        let mut to_delete: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for entry in &mut self.entries {
            let expired = entry
                .audio
                .as_ref()
                .is_some_and(|_| now_ms.saturating_sub(entry.created_ms) > AUDIO_RETENTION_MS);
            if expired
                && let Some(name) = entry.audio.take()
                && seen.insert(name.clone())
            {
                to_delete.push(name);
            }
        }
        // referenced-and-expired files plus unreferenced orphans; the
        // name guards make stale names impossible to confuse
        if let Ok(names) = fs::read_dir(&self.audio_dir) {
            let referenced: std::collections::HashSet<&str> = self
                .entries
                .iter()
                .filter_map(|e| e.audio.as_deref())
                .collect();
            for item in names.flatten() {
                if let Ok(name) = item.file_name().into_string() {
                    // .wav is a committed reference or an orphan; .wav.tmp
                    // is a write_audio crash sidecar the rename never made
                    let audio_artifact = name.ends_with(".wav") || name.ends_with(".wav.tmp");
                    if !audio_artifact || referenced.contains(name.as_str()) {
                        continue;
                    }
                    let expired = fs::metadata(item.path())
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|m| {
                            m.duration_since(std::time::UNIX_EPOCH)
                                .ok()
                                .map(|d| now_ms > d.as_millis() as u64 + AUDIO_RETENTION_MS)
                        })
                        .unwrap_or(false);
                    if expired && seen.insert(name.clone()) {
                        to_delete.push(name);
                    }
                }
            }
        }
        if to_delete.is_empty() {
            return 0;
        }
        self.save();
        let pruned = to_delete.len();
        for name in to_delete {
            let path = self.audio_dir.join(&name);
            if let Err(e) = fs::remove_file(&path) {
                log::warn!("dictation audio prune failed for {name}: {e}");
            }
        }
        pruned
    }

    /// Removes one entry by id: the row leaves the persisted list and the
    /// entry's own audio file goes with it — delete is total (the panel's
    /// delete acts on text AND audio; a lone transcript with an audible
    /// file behind it is data the user asked to be rid of). Crash-safe by
    /// the same order as prune: the entry list is saved first, the file
    /// deleted after, so an interrupted delete leaves an orphan the sweep
    /// removes (never a dangling reference). Returns the removed entry
    /// with the number of audio files that refused deletion (a locked
    /// file case: the row is gone, the bytes may linger — the caller
    /// surfaces that, the next load's sweep gets another pass), or `None`
    /// when no row carries `id` (a stale panel list racing a mutation
    /// elsewhere: the call is an honest no-op, not an error).
    pub fn delete_entry(&mut self, id: u64) -> Option<(DictationEntry, usize)> {
        self.ensure_loaded();
        let idx = self.entries.iter().position(|e| e.id == id)?;
        let entry = self.entries.remove(idx);
        self.save();
        let audio_failed = match &entry.audio {
            Some(name) => {
                let path = self.audio_dir.join(name);
                match fs::remove_file(&path) {
                    Ok(()) => 0,
                    Err(e) => {
                        log::warn!("dictation audio delete failed for {name}: {e}");
                        1
                    }
                }
            }
            None => 0,
        };
        Some((entry, audio_failed))
    }

    /// Removes every entry and deletes every audio artifact under the
    /// audio dir: the clear-all surface (#200), the same drain the tray's
    /// store sync follows. Returns (removed rows, audio files that
    /// refused deletion — the next load's sweep gets another pass).
    pub fn clear_all(&mut self) -> (usize, usize) {
        self.ensure_loaded();
        let removed = self.entries.len();
        if removed == 0 {
            return (0, 0);
        }
        self.entries = Vec::new();
        self.save();
        let mut audio_failed = 0usize;
        if let Ok(names) = fs::read_dir(&self.audio_dir) {
            for item in names.flatten() {
                if let Ok(name) = item.file_name().into_string()
                    && (name.ends_with(".wav") || name.ends_with(".wav.tmp"))
                    && let Err(e) = fs::remove_file(item.path())
                {
                    log::warn!("dictation audio clear failed for {name}: {e}");
                    audio_failed += 1;
                }
            }
        }
        (removed, audio_failed)
    }

    /// Replaces one entry's transcript (the Re-transcribe write surface,
    /// #200): id, created_ms, audio reference stay — the update rewords
    /// the take that exists, it never re-dates it. The `chain` slot is
    /// replaced whenever `Some` arrives: the receipt must describe the
    /// text it sits on (a redo names itself, the re-transcribe surface
    /// passes its own receipt; `None` keeps the old receipt). Same for
    /// `flow`: a redo always carries the run id that produced the new
    /// text, so the entry's trace id names its latest run. Returns the
    /// updated entry, or `None` when the id is gone (the same
    /// stale-list posture as `delete_entry`). Write-through save keeps
    /// the file honest for the next load.
    pub fn update_transcript(
        &mut self,
        id: u64,
        text: String,
        chain: Option<String>,
        flow: Option<String>,
    ) -> Option<DictationEntry> {
        self.ensure_loaded();
        let entry = self.entries.iter_mut().find(|e| e.id == id).map(|e| {
            e.text = text;
            if chain.is_some() {
                e.chain = chain;
            }
            if flow.is_some() {
                e.flow = flow;
            }
            e.clone()
        })?;
        self.save();
        Some(entry)
    }

    /// The saved WAV bytes for one entry: the Re-transcribe input. The
    /// toctou case (the file gone at click time) refuses here — the
    /// caller surfaces a visible failure, never a silent crash — and for
    /// a `FileGone` the dead reference is dropped at once so the entry's
    /// audio slot goes stale immediately.
    /// The chain receipt of entry `id` — the redo context's source: a
    /// re-transcribe (#200/#230) replays the app context the take was
    /// spoken in, not whatever holds focus at the click. `None` is simply
    /// "the entry's chain names no context" (old entries, receipts).
    pub fn chain_of(&self, id: u64) -> Option<String> {
        self.entries
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.chain.clone())
    }

    pub fn saved_audio(&mut self, id: u64) -> Result<Vec<u8>, AudioRefusal> {
        self.ensure_loaded();
        let Some(name) = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.audio.clone())
        else {
            let has_entry = self.entries.iter().any(|e| e.id == id);
            return Err(if has_entry {
                AudioRefusal::NoAudio(id)
            } else {
                AudioRefusal::NoEntry(id)
            });
        };
        let path = self.audio_dir.join(&name);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => {
                // the file is really gone: the dead reference drops (and
                // is persisted) so the next reader hears it
                log::warn!("dictation audio read failed for {name}: {e}");
                if let Some(entry) = self
                    .entries
                    .iter_mut()
                    .find(|e| e.audio.as_deref() == Some(name.as_str()))
                {
                    entry.audio = None;
                    self.save();
                }
                return Err(AudioRefusal::FileGone(id));
            }
        };
        // envelope-shaped bytes decrypt; legacy plaintext bytes (a
        // pre-encryption install the migration pass misses) wrap in place
        // and read back — the plaintext form never survives the read
        let opened = std::str::from_utf8(&bytes)
            .ok()
            .map(|text| crypt::open_envelope(self.keys.as_ref(), text));
        match opened {
            Some(OpenEnvelope::Plain(wav)) => Ok(wav),
            // the payload likely survived untouched: the audio reference
            // stays, a keyful later read decrypts it — same posture as
            // the store file's locked parking, never a ref drop
            Some(OpenEnvelope::Locked) => Err(AudioRefusal::Locked(
                id,
                "keychain unavailable (locked away; reads back on a later run)".to_string(),
            )),
            // proven unreadable through any key: dead reference, dropped
            // like the vanished-file case
            Some(OpenEnvelope::Corrupt) => {
                log::warn!(
                    "dictation audio artifact for {name} is undecryptable; dropping its reference"
                );
                if let Some(entry) = self
                    .entries
                    .iter_mut()
                    .find(|e| e.audio.as_deref() == Some(name.as_str()))
                {
                    entry.audio = None;
                    self.save();
                }
                Err(AudioRefusal::FileGone(id))
            }
            // not envelope-shaped (raw wav bytes, or non-utf8 raw bytes):
            // the legacy plain audio — encrypt it at once, wrapped in
            // place, and hand back the take's own bytes. A failed wrap
            // keeps the reference (the plain bytes are still there and a
            // later read retries); an unavailable key keeps it too, the
            // same locked posture as an envelope.
            _ => match crypt::encrypt_bytes(self.keys.as_ref(), &bytes) {
                Some(wrapped) => {
                    match write_audio_bytes(&self.audio_dir, &name, wrapped.as_bytes()) {
                        Ok(()) => Ok(bytes),
                        Err(e) => {
                            log::warn!(
                                "dictation audio wrap rewrite failed for {name}: {e}; the reference stays"
                            );
                            Err(AudioRefusal::Locked(
                                id,
                                format!("wrap rewrite failed: {e}"),
                            ))
                        }
                    }
                }
                None => Err(AudioRefusal::Locked(
                    id,
                    "no usable key (plain audio wraps on a later run)".to_string(),
                )),
            },
        }
    }

    /// Every entry, oldest first — the panel's read surface (#200). The
    /// panel filters `discarded` behind Show Discarded.
    pub fn history(&mut self) -> Vec<DictationEntry> {
        self.ensure_loaded();
        self.entries.clone()
    }

    /// The last-dictation slot: the newest take with a transcript — a
    /// saved-discarded entry (empty text) never becomes the resend slot,
    /// even as the head (#199: resending a discard would paste "").
    pub fn last(&mut self) -> Option<DictationEntry> {
        self.ensure_loaded();
        self.entries.iter().rev().find(|e| !e.discarded).cloned()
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
        // required encryption, shared with the clipboard store: no usable
        // key means nothing is written — the store is encrypted or never
        // written, and durability resumes on a later save
        let Some(encrypted) = crypt::encrypt_bytes(self.keys.as_ref(), &body) else {
            return;
        };
        // the parent dir may not exist yet (first text-only take on a
        // fresh profile skips write_audio): create it before the temp
        // write or every save fails silently
        if let Some(Err(e)) = self.path.parent().map(fs::create_dir_all) {
            log::error!("dictation store dir create failed: {e}");
            return;
        }
        let tmp = tmp_path(&self.path);
        let write = fs::File::create(&tmp)
            .and_then(|mut f| {
                f.write_all(encrypted.as_bytes())?;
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

/// One audio artifact's atomic write: envelope bytes in, temp + rename +
/// `0600` out, so no half-written wav ever sits under a committed
/// entry's reference.
fn write_audio_bytes(audio_dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let path = audio_dir.join(name);
    let tmp = audio_dir.join(format!("{name}.tmp"));
    fs::create_dir_all(audio_dir)?;
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    set_private_mode(&tmp)?;
    fs::rename(&tmp, &path)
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

/// The audio dir sits store-adjacent: beside `dictations.json` as
/// `dictations.json.audio/`, so a store-attached data dir keeps every
/// persisted artifact together; shots mode (no path) never has one.
fn audio_dir_for(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| format!("{}.audio", n.to_string_lossy()))
        .unwrap_or_else(|| "dictations.json.audio".to_owned());
    match path.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Same-corrupt-sidecar posture as the storefile module's parking.
fn park(path: &Path) {
    if let Err(e) = fs::rename(path, parked_path(path, "corrupt")) {
        log::error!("dictation store park failed: {e}");
    }
}

/// The parked sibling of the store file: `dictations.json` keeps its full
/// name and gains a suffix (`dictations.json.corrupt`,
/// `dictations.json.locked`).
fn parked_path(path: &Path, suffix: &str) -> PathBuf {
    let name = path.file_name().map_or_else(
        || "dictations.json".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let mut parked = path.to_path_buf();
    parked.set_file_name(format!("{name}.{suffix}"));
    parked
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
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    use crate::dictation::wav::encode_wav_pcm16;

    fn store(dir: &Path) -> DictationStore {
        DictationStore::for_tests(dir.join("dictations.json"))
    }

    fn fresh() -> (tempfile::TempDir, DictationStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let s = store(dir.path());
        (dir, s)
    }

    fn take(text: &str, created_ms: u64) -> TakeRecord {
        TakeRecord {
            text: text.to_owned(),
            created_ms,
            duration_ms: 5_000,
            ..TakeRecord::default()
        }
    }

    /// The 30-day boundary's constant: one day under (retained) and one
    /// day over (pruned), so the ms math in every retention test is exact.
    const RETENTION: u64 = AUDIO_RETENTION_MS;

    fn wav_bytes() -> Vec<u8> {
        encode_wav_pcm16(&[100, -100], 16_000)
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
        s.record_take(take("first", 100));
        s.record_take(TakeRecord {
            text: "second".into(),
            raw: Some("raw-b".into()),
            chain: Some("c1".into()),
            created_ms: 200,
            duration_ms: 5_000,
            ..TakeRecord::default()
        });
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
                let mut s = DictationStore::for_tests(path.clone());
                s.record_take(take(&format!("take-{round}"), 42));
            }
            let mut again = DictationStore::for_tests(path);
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
        let mut s = DictationStore::for_tests(path.clone());
        assert!(s.last().is_none());
        assert!(!path.exists(), "corrupt file parked out of the way");
        assert!(dir.path().join("dictations.json.corrupt").exists());
        // and a later record rewrites a healthy file over the empty start
        s.record_take(take("after", 1));
        let mut reopen = DictationStore::for_tests(path);
        assert_eq!(reopen.last().expect("slot").text, "after");
    }

    #[test]
    fn unix_store_file_is_private() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("dictations.json");
            let mut s = DictationStore::for_tests(path.clone());
            s.record_take(take("private", 1));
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
        let mut s = DictationStore::for_tests(path.clone());
        s.record_take(take("clean", 1));
        assert!(path.exists());
        assert!(!dir.path().join("dictations.json.tmp").exists());
    }

    // ——— audio persistence (#199) ———

    #[test]
    fn the_take_wav_is_saved_and_referenced() {
        let (dir, mut s) = fresh();
        // recent take (the record-time pass would prune an aged one)
        let entry = s
            .record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("with audio", now_ms())
            })
            .expect("stored");
        let audio_dir = dir.path().join("dictations.json.audio");
        let path = audio_dir.join(entry.audio.as_deref().expect("audio name"));
        assert!(path.exists(), "the wav lives in the audio dir: {path:?}");
        let on_disk = fs::read(&path).expect("read");
        assert!(
            std::str::from_utf8(&on_disk)
                .map(|t| t.contains(r#""enc":"aes-256-gcm""#))
                .unwrap_or(false),
            "the audio artifact is an envelope, never plaintext wav"
        );
        assert_eq!(
            s.saved_audio(entry.id).expect("audio bytes"),
            wav_bytes(),
            "the store decrypts its own envelope"
        );
    }

    #[test]
    fn the_audio_artifact_survives_reopening() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let (mut name, expected) = (String::new(), wav_bytes());
        {
            let mut s = DictationStore::for_tests(path.clone());
            if let Some(entry) = s.record_take(TakeRecord {
                wav: Some(expected.clone()),
                ..take("audio across reopen", now_ms())
            }) {
                name = entry.audio.expect("audio name");
            }
        }
        let mut again = DictationStore::for_tests(path);
        let head = again.last().expect("slot");
        assert_eq!(head.audio.as_deref(), Some(name.as_str()));
        assert_eq!(
            again.saved_audio(head.id).expect("decrypted wav"),
            expected,
            "the envelope decrypts back to the take's own wav"
        );
    }

    #[test]
    fn a_take_without_wav_carries_no_audio_reference() {
        let (dir, mut s) = fresh();
        let entry = s.record_take(take("text only", 1)).expect("stored");
        assert!(entry.audio.is_none());
        assert!(!dir.path().join("dictations.json.audio").exists());
    }

    // ——— every take is stored ———

    #[test]
    fn sub_second_takes_are_stored_too() {
        let (_dir, mut s) = fresh();
        let entry = s
            .record_take(TakeRecord {
                duration_ms: 400,
                discarded: true,
                note: Some("discard gesture".into()),
                ..take("", 1)
            })
            .expect("an accidental tap is still a recording");
        assert!(entry.discarded);
        let (_dir2, mut s2) = fresh();
        assert!(
            s2.record_take(TakeRecord {
                duration_ms: 999,
                ..take("too short", 1)
            })
            .is_some(),
            "a sub-second take lands in history"
        );
    }

    #[test]
    fn exactly_one_second_is_stored() {
        let (_dir, mut s) = fresh();
        let entry = s
            .record_take(TakeRecord {
                duration_ms: 1_000,
                ..take("boundary", 1)
            })
            .expect("every take is stored");
        assert_eq!(entry.text, "boundary");
    }

    // ——— discarded entries ———

    #[test]
    fn discarded_takes_are_stored_flagged_with_note() {
        let (_dir, mut s) = fresh();
        let entry = s
            .record_take(TakeRecord {
                discarded: true,
                note: Some("capture stream error: gone".into()),
                ..take("", 1)
            })
            .expect("discarded take stored");
        assert!(entry.discarded, "the flag the Show-Discarded read picks");
        assert!(entry.audio.is_none());
        assert!(entry.note.is_some());
        assert!(entry.text.is_empty(), "a discard has no transcript");
        let history = s.history();
        assert_eq!(history.len(), 1);
        assert!(history[0].discarded);
    }

    #[test]
    fn the_discarded_flag_round_trips_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        {
            let mut s = DictationStore::for_tests(path.clone());
            s.record_take(TakeRecord {
                discarded: true,
                note: Some("cancelled".into()),
                ..take("", 5)
            });
        }
        let mut again = DictationStore::for_tests(path);
        let head = again
            .history()
            .into_iter()
            .find(|e| e.discarded)
            .expect("discarded entry survives the file");
        assert!(head.discarded, "flag survives the file round trip");
        assert_eq!(head.note.as_deref(), Some("cancelled"));
        assert!(head.text.is_empty());
        // the resend slot skips discards entirely
        assert!(again.last().is_none());
        // and an ordinary take reads through the same format with no flags
        let mut fresh_store = DictationStore::for_tests(dir.path().join("dictations.json"));
        fresh_store.record_take(take("plain", 10));
        if let Some(plain) = fresh_store.history().last() {
            assert!(!plain.discarded);
            assert!(plain.note.is_none());
            assert_eq!(plain.text, "plain");
        };
    }

    // ——— retention + prune (#199) ———

    #[test]
    fn audio_older_than_30_days_is_pruned_text_survives() {
        let dir = tempfile::tempdir().expect("tempdir");
        // seeded + a controlled clock: the retention decision must be exact
        let base = 1_000_000u64;
        seed_audio(dir.path(), "dictation-1-old.wav");
        seed_audio(dir.path(), "dictation-2-new.wav");
        fs::write(
            dir.path().join("dictations.json"),
            r#"[[{"id":1,"created_ms":1000000,"text":"old take","audio":"dictation-1-old.wav"},{"id":2,"created_ms":1060000,"text":"new take","audio":"dictation-2-new.wav"}],3]"#,
        )
        .unwrap();
        // two entries seeded against a clock still inside the window; the
        // decision (and only the boundary crossing) is what deletes
        let (mut s, at) = store_with_clock(dir.path(), base + 1_000);
        assert!(s.history().iter().all(|e| e.audio.is_some()), "young keep");
        at.store(base + RETENTION + 1_000, Ordering::Relaxed);
        let pruned = s.prune_audio(at.load(Ordering::Relaxed));
        assert_eq!(pruned, 1, "only the expired take's audio went");
        let audio_dir = dir.path().join("dictations.json.audio");
        assert!(
            !audio_dir.join("dictation-1-old.wav").exists(),
            "expired audio file deleted"
        );
        assert!(
            audio_dir.join("dictation-2-new.wav").exists(),
            "the younger-named file survives"
        );
        let entries = s.history();
        assert_eq!(entries.len(), 2, "entries survive; text is indefinite");
        assert_eq!(entries[0].text, "old take");
        assert!(entries[0].audio.is_none(), "the cleared reference saved");
        assert_eq!(entries[1].text, "new take");
    }

    #[test]
    fn exactly_30_day_old_audio_is_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        let created = 2_000_000u64;
        seed_audio(dir.path(), "dictation-1-boundary.wav");
        fs::write(
            dir.path().join("dictations.json"),
            r#"[[{"id":1,"created_ms":2000000,"text":"boundary take","audio":"dictation-1-boundary.wav"}],2]"#,
        )
        .unwrap();
        // a store whose clock sits exactly at the window: the load-time
        // pass retains the file (exactly 30 days is kept, not deleted)
        let (mut s, _at) = store_with_clock(dir.path(), created + RETENTION);
        let entries = s.history();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].audio.is_some(), "exactly 30 days is retained");
        assert!(
            dir.path()
                .join("dictations.json.audio")
                .join("dictation-1-boundary.wav")
                .exists()
        );
        // one millisecond past the window goes
        let pruned = s.prune_audio(created + RETENTION + 1);
        assert_eq!(pruned, 1);
        assert_eq!(
            s.history()[0].text,
            "boundary take",
            "the text survives its audio"
        );
        assert!(s.history()[0].audio.is_none());
    }

    /// A dir-located store whose clock reads a fixed cell (set the cell
    /// before any retention decision to pin the exact age; `Ordering::Relaxed`
    /// imports live in the tests module header).
    fn store_with_clock(dir: &Path, at: u64) -> (DictationStore, std::sync::Arc<AtomicU64>) {
        let cell = std::sync::Arc::new(AtomicU64::new(at));
        let read = cell.clone();
        (
            DictationStore::with_keys_and_clock(
                dir.join("dictations.json"),
                std::sync::Arc::new(FakeKey::with(FakeKey::derived_from(
                    dir.join("dictations.json").to_string_lossy().as_ref(),
                ))),
                std::sync::Arc::new(move || read.load(Ordering::Relaxed)),
            ),
            cell,
        )
    }

    /// Seeds an audio file in the tempdir's audio dir, for tests that need
    /// a controlled `now` (record's own prune uses the real clock and
    /// would race a hand-set age); the store JSON itself is written inline.
    fn seed_audio(dir_path: &Path, audio_name: &str) {
        let audio_dir = dir_path.join("dictations.json.audio");
        fs::create_dir_all(&audio_dir).unwrap();
        fs::write(audio_dir.join(audio_name), wav_bytes()).unwrap();
    }

    #[test]
    fn the_prune_pass_runs_on_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        // seeded directly: a record with a past created_ms would hit the
        // record-time prune against the real clock before load ever runs
        seed_audio(dir.path(), "dictation-1-aged.wav");
        fs::write(
            &path,
            r#"[[{"id":1,"created_ms":3000000,"text":"aged","audio":"dictation-1-aged.wav"}],2]"#,
        )
        .unwrap();
        let audio_path = dir
            .path()
            .join("dictations.json.audio")
            .join("dictation-1-aged.wav");
        assert!(audio_path.exists());
        // a fresh instance loads, prunes expired audio by age, and keeps
        // the entry itself
        let mut again = DictationStore::for_tests(path);
        let entries = again.history();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].audio.is_none());
        assert!(!audio_path.exists(), "pruned on load");
        assert_eq!(entries[0].text, "aged");
    }

    #[test]
    fn unreferenced_orphan_audio_is_swept_with_age() {
        // the crash-after-entry-save-before-file-delete window leaves an
        // orphan; the next load's sweep removes it once it has aged out
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let audio_dir = dir.path().join("dictations.json.audio");
        fs::create_dir_all(&audio_dir).unwrap();
        let orphan = audio_dir.join("dictation-99-1.wav");
        fs::write(&orphan, wav_bytes()).unwrap();
        set_orphan_mtime(&orphan, now_ms().saturating_sub(RETENTION + 10_000));
        let mut s = DictationStore::for_tests(path);
        let pruned = s.prune_audio(now_ms());
        assert_eq!(pruned, 1);
        assert!(!orphan.exists());
    }

    #[test]
    fn referenced_audio_never_goes_to_the_orphan_sweep() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let audio_dir = dir.path().join("dictations.json.audio");
        {
            let mut s = DictationStore::for_tests(path.clone());
            s.record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("referenced", now_ms())
            });
        }
        // no sweep touch: only .wav names unreferenced go; the store's own
        // committed file survives even when freshly written
        let mut s = DictationStore::for_tests(path);
        let pruned = s.prune_audio(now_ms());
        assert_eq!(pruned, 0);
        assert!(std::fs::read_dir(&audio_dir).unwrap().next().is_some());
    }

    #[test]
    fn prune_never_touches_a_not_yet_committed_reference() {
        // crash-safety shape: prune deletes only audio whose entries were
        // already saved. Simulate the save-crash: an audio file written,
        // no entry saved to disk (a second store instance reads only the
        // committed file) — prune on the reader leaves the fresh orphan
        // alone (too young), so nothing mid-record is destroyed.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        {
            let mut s = DictationStore::for_tests(path.clone());
            s.record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("committed", now_ms())
            });
        }
        // a concurrent writer's file (committed nowhere yet)
        let audio_dir = dir.path().join("dictations.json.audio");
        let fresh = audio_dir.join("dictation-77-2.wav");
        fs::write(&fresh, wav_bytes()).unwrap();
        let mut s = DictationStore::for_tests(path);
        assert_eq!(s.prune_audio(now_ms()), 0, "young orphan stays");
        assert!(fresh.exists(), "nothing mid-record was destroyed");
        assert!(s.history().iter().any(|e| e.audio.is_some()));
    }

    #[test]
    fn save_during_prune_keeps_both_artifacts_consistent() {
        // the record → save → prune sequence leaves the committed file with
        // both takes and both audio files present (the store's own thread
        // ordering guarantees this; the test pins the observable outcome)
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let mut s = DictationStore::for_tests(path);
        s.record_take(TakeRecord {
            wav: Some(wav_bytes()),
            ..take("a", now_ms().saturating_sub(1_000))
        });
        s.record_take(TakeRecord {
            wav: Some(wav_bytes()),
            ..take("b", now_ms())
        });
        let count: usize = s.history().iter().filter(|e| e.audio.is_some()).count();
        assert_eq!(count, 2);
        let wav_files: usize = std::fs::read_dir(dir.path().join("dictations.json.audio"))
            .unwrap()
            .filter_map(|i| i.ok())
            .filter(|i| {
                i.file_name()
                    .into_string()
                    .is_ok_and(|n| n.ends_with(".wav"))
            })
            .count();
        assert_eq!(wav_files, 2);
    }

    #[test]
    fn a_crashed_write_sidecar_is_swept_with_age() {
        // write_audio's .wav.tmp sidecar (a crash between write and
        // rename) never becomes a reference: the sweep removes it once it
        // has aged out, like any other unreferenced artifact
        let dir = tempfile::tempdir().expect("tempdir");
        let audio_dir = dir.path().join("dictations.json.audio");
        fs::create_dir_all(&audio_dir).unwrap();
        let sidecar = audio_dir.join("dictation-5-6.wav.tmp");
        fs::write(&sidecar, wav_bytes()).unwrap();
        set_orphan_mtime(&sidecar, now_ms().saturating_sub(RETENTION + 10_000));
        let mut s = DictationStore::for_tests(dir.path().join("dictations.json"));
        assert_eq!(s.prune_audio(now_ms()), 1);
        assert!(!sidecar.exists());
    }

    #[test]
    fn a_young_write_sidecar_survives_the_sweep() {
        let dir = tempfile::tempdir().expect("tempdir");
        let audio_dir = dir.path().join("dictations.json.audio");
        fs::create_dir_all(&audio_dir).unwrap();
        let sidecar = audio_dir.join("dictation-6-7.wav.tmp");
        fs::write(&sidecar, wav_bytes()).unwrap();
        let mut s = DictationStore::for_tests(dir.path().join("dictations.json"));
        assert_eq!(s.prune_audio(now_ms()), 0, "a live write's sidecar stays");
        assert!(sidecar.exists());
    }

    #[test]
    fn a_dangling_audio_reference_is_dropped_on_load() {
        // the entry is committed, the file is gone (a manual delete, a
        // backup restore): the load drops the ghost ref and keeps the text
        let dir = tempfile::tempdir().expect("tempdir");
        // recent created_ms, so only the missing file can drop the ref
        let created = now_ms().saturating_sub(10_000);
        fs::write(
            dir.path().join("dictations.json"),
            format!(
                r#"[[{{"id":1,"created_ms":{created},"text":"lost audio take","audio":"dictation-1-{created}.wav"}}],2]"#
            ),
        )
        .unwrap();
        let mut s = store(dir.path());
        let entries = s.history();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].audio.is_none(), "the ghost ref is dropped");
        assert_eq!(entries[0].text, "lost audio take");
        // and the cleared ref is persisted, not recomputed on every load
        let mut again = DictationStore::for_tests(dir.path().join("dictations.json"));
        assert!(again.history()[0].audio.is_none());
    }

    #[test]
    fn a_present_audio_reference_survives_the_load_check() {
        let (dir, mut s) = fresh();
        let entry = s
            .record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("kept audio", now_ms())
            })
            .expect("stored");
        let mut again = DictationStore::for_tests(dir.path().join("dictations.json"));
        let head = again.last().expect("slot");
        assert_eq!(
            head.audio.as_deref(),
            entry.audio.as_deref(),
            "real refs stay"
        );
    }

    // ——— encryption (shared crypt envelope, #enc-dictation) ———

    #[test]
    fn encrypted_store_saves_and_loads_with_the_plaintext_never_on_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let (mut s, audio) = (store(dir.path()), wav_bytes());
        s.record_take(TakeRecord {
            wav: Some(audio.clone()),
            raw: Some("secret raw variant".into()),
            ..take("secret whisper", now_ms())
        });
        s.record_take(take("secret text", 2));
        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains(r#""enc":"aes-256-gcm""#),
            "envelope on disk"
        );
        for secret in ["secret whisper", "secret raw variant", "secret text"] {
            assert!(
                !on_disk.contains(secret),
                "plaintext leaked to disk: {secret}"
            );
        }
        // the audio dir's artifact is an envelope too (checked per-file in
        // the_take_wav_is_saved_and_referenced; here the store file only)
        let mut reopen = DictationStore::for_tests(path);
        let entries = reopen.history();
        assert_eq!(entries[0].text, "secret whisper");
        assert_eq!(entries[0].raw.as_deref(), Some("secret raw variant"));
        assert_eq!(
            reopen.saved_audio(entries[0].id).expect("audio"),
            audio,
            "the wav decrypts to its own bytes"
        );
        assert_eq!(entries[1].text, "secret text");
    }

    #[test]
    fn legacy_plaintext_store_migrates_to_an_envelope_on_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let created = now_ms().saturating_sub(1_000);
        let audio_dir = dir.path().join("dictations.json.audio");
        fs::create_dir_all(&audio_dir).unwrap();
        fs::write(audio_dir.join("dictation-1-1.wav"), wav_bytes()).unwrap();
        fs::write(
            &path,
            format!(
                r#"[[{{"id":1,"created_ms":{created},"text":"old plain take","audio":"dictation-1-1.wav"}}],2]"#
            ),
        )
        .unwrap();
        let mut s = store(dir.path());
        let entries = s.history();
        assert_eq!(entries[0].text, "old plain take");
        // the plaintext store file is gone: the envelope took its place
        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains(r#""enc":"aes-256-gcm""#));
        assert!(!on_disk.contains("old plain take"));
        // the plaintext wav is wrapped in place, and reads back
        let artifact = fs::read_to_string(audio_dir.join("dictation-1-1.wav")).unwrap();
        assert!(artifact.contains(r#""enc":"aes-256-gcm""#));
        assert_eq!(s.saved_audio(entries[0].id).unwrap(), wav_bytes());
    }

    #[test]
    fn legacy_plain_audio_wraps_lazily_when_the_migration_pass_misses_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let mut s = store(dir.path());
        let entry = s
            .record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("audio across the wrap", now_ms())
            })
            .expect("stored");
        let artifact_name = entry.audio.expect("audio name");
        let artifact = dir
            .path()
            .join("dictations.json.audio")
            .join(&artifact_name);
        // simulate a file the migration pass missed: the plaintext bytes
        // replaced the envelope (an external copy, an interrupted write)
        fs::write(&artifact, wav_bytes()).unwrap();
        let mut again = DictationStore::for_tests(path);
        assert_eq!(
            again.saved_audio(entry.id).expect("wrapped readback"),
            wav_bytes(),
            "the plain legacy bytes read back as the take's audio"
        );
        assert!(
            fs::read_to_string(&artifact)
                .unwrap()
                .contains(r#""enc":"aes-256-gcm""#),
            "the lazy wrap replaced the plaintext artifact"
        );
    }

    #[test]
    fn a_keyless_store_persists_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let mut s = DictationStore::with_keys(path.clone(), std::sync::Arc::new(FakeKey::gone()));
        s.record_take(TakeRecord {
            wav: Some(wav_bytes()),
            ..take("guarded", now_ms())
        });
        assert!(!path.exists(), "no store written without a key");
        let audio_dir = dir.path().join("dictations.json.audio");
        let wavs = fs::read_dir(&audio_dir)
            .map(|names| names.flatten().count())
            .unwrap_or(0);
        assert_eq!(wavs, 0, "no plaintext wav lands without a key");
        assert_eq!(s.last().expect("in-memory head").text, "guarded");
    }

    #[test]
    fn a_locked_encrypted_store_parks_and_restores() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let mut s = DictationStore::with_keys(
            path.clone(),
            std::sync::Arc::new(FakeKey::with(FakeKey::derived_from("locked-test"))),
        );
        s.record_take(take("precious take", 1));
        // keyless load: the file parks to .locked, the store starts empty
        let mut gone =
            DictationStore::with_keys(path.clone(), std::sync::Arc::new(FakeKey::gone()));
        assert!(gone.last().is_none());
        assert!(!path.exists(), "live file parked");
        assert!(dir.path().join("dictations.json.locked").exists());
        // key back: the parked file restores
        let mut back = DictationStore::with_keys(
            path.clone(),
            std::sync::Arc::new(FakeKey::with(FakeKey::derived_from("locked-test"))),
        );
        assert_eq!(back.last().expect("restored slot").text, "precious take");
        assert!(!dir.path().join("dictations.json.locked").exists());
    }

    #[test]
    fn a_crashed_store_sidecar_is_dropped_on_load() {
        // a crash mid-save leaves the .tmp sidecar behind; the next load
        // drops it before reading anything (storefile parity)
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("dictations.json.tmp"), b"stale").unwrap();
        let _ = store(dir.path()).last();
        assert!(!dir.path().join("dictations.json.tmp").exists());
    }

    #[test]
    fn an_undecryptable_store_parks_corrupt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        fs::write(&path, r#"{"v":1,"enc":"aes-256-gcm","data":"AAAA"}"#).unwrap();
        let mut s = store(dir.path());
        assert!(s.last().is_none());
        assert!(!path.exists(), "undecryptable file parked");
        assert!(dir.path().join("dictations.json.corrupt").exists());
    }

    #[test]
    fn a_locked_audio_envelope_keeps_the_reference() {
        // R1's posture: an audio artifact whose key is away refuses as
        // Locked and keeps its entry's audio slot — the payload reads
        // back on a keyful run, the same parking semantics as the store
        // file (the store file here stays legacy plaintext, so the load
        // itself succeeds; only the artifact is sealed)
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let artifact_dir = dir.path().join("dictations.json.audio");
        fs::create_dir_all(&artifact_dir).unwrap();
        let wrapped_name = "dictation-9-9.wav";
        let sealed_wav = crypt::encrypt_bytes(
            &FakeKey::with(FakeKey::derived_from("sealed-wav")),
            &wav_bytes(),
        )
        .expect("sealed wav");
        fs::write(artifact_dir.join(wrapped_name), sealed_wav.as_bytes()).unwrap();
        let created = now_ms().saturating_sub(1_000);
        fs::write(
            &path,
            format!(
                r#"[[{{"id":1,"created_ms":{created},"text":"plain store, sealed audio","audio":"{wrapped_name}"}}],2]"#
            ),
        )
        .unwrap();
        let mut s = DictationStore::with_keys(path, std::sync::Arc::new(FakeKey::gone()));
        assert!(
            matches!(s.saved_audio(1), Err(AudioRefusal::Locked(..))),
            "a sealed artifact behind a missing key refuses as Locked"
        );
        assert!(
            s.history()[0].audio.as_deref() == Some(wrapped_name),
            "the reference was never dropped"
        );
        // and the keyful read decrypts the untouched envelope
        let mut back = DictationStore::with_keys(
            dir.path().join("dictations.json"),
            std::sync::Arc::new(FakeKey::with(FakeKey::derived_from("sealed-wav"))),
        );
        assert_eq!(back.saved_audio(1).unwrap(), wav_bytes());
    }

    #[test]
    fn a_failed_audio_wrap_keeps_the_reference() {
        // R2's posture: a transient wrap-failure (an unwritable audio dir)
        // refuses the read without erasing the entry's audio slot — the
        // plain bytes are untouched on disk and a later read retries
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut s = store(dir.path());
        let entry = s
            .record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("wrap me", now_ms())
            })
            .expect("stored");
        let artifact = dir
            .path()
            .join("dictations.json.audio")
            .join(entry.audio.as_deref().expect("audio name"));
        // the envelope is stripped back to plain bytes: as if the
        // migration pass missed this file
        fs::write(&artifact, wav_bytes()).unwrap();
        // and the dir refuses writes: the wrap's temp file cannot land
        let audio_dir = dir.path().join("dictations.json.audio");
        fs::set_permissions(&audio_dir, fs::Permissions::from_mode(0o500)).unwrap();
        let refused = match s.saved_audio(entry.id) {
            Err(AudioRefusal::Locked(..)) => true,
            other => {
                fs::set_permissions(&audio_dir, fs::Permissions::from_mode(0o700)).unwrap();
                panic!("expected Locked, got {other:?}")
            }
        };
        fs::set_permissions(&audio_dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(refused);
        assert_eq!(
            s.history()[0].audio.as_deref(),
            entry.audio.as_deref(),
            "the reference was never dropped"
        );
        // a retry after the dir is writable wraps and reads
        assert_eq!(s.saved_audio(entry.id).unwrap(), wav_bytes());
    }

    #[test]
    fn a_wrong_key_store_parks_corrupt_not_crash() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        {
            let mut s = DictationStore::with_keys(
                path.clone(),
                std::sync::Arc::new(FakeKey::with(FakeKey::derived_from("key-a"))),
            );
            s.record_take(take("from another key", 1));
        }
        let mut wrong = DictationStore::with_keys(
            path.clone(),
            std::sync::Arc::new(FakeKey::with(FakeKey::derived_from("key-b"))),
        );
        assert!(wrong.last().is_none());
        assert!(dir.path().join("dictations.json.corrupt").exists());
    }

    // ——— the panel's mutations (#200) ———

    #[test]
    fn delete_entry_removes_the_row_and_its_audio_file() {
        let (dir, mut s) = fresh();
        let kept = s.record_take(take("kept", 1)).expect("stored");
        let gone = s
            .record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("gone with audio", 2)
            })
            .expect("stored");
        let audio_path = dir
            .path()
            .join("dictations.json.audio")
            .join(gone.audio.as_deref().expect("audio name"));

        let (removed, audio_failed) = s.delete_entry(gone.id).expect("removed");
        assert_eq!(audio_failed, 0, "a deleteable file reports 0 failures");
        assert_eq!(removed.text, "gone with audio");
        assert!(!audio_path.exists(), "the entry's own audio went with it");
        let rows = s.history();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, kept.id, "the untouched take stays");
        // the removal is persisted, not just in-memory
        assert_eq!(
            DictationStore::for_tests(dir.path().join("dictations.json"))
                .history()
                .len(),
            1
        );
    }

    #[test]
    fn delete_of_an_unknown_id_is_a_honest_no_op() {
        let (_dir, mut s) = fresh();
        s.record_take(take("only", 1));
        assert!(s.delete_entry(999).is_none());
        assert_eq!(s.history().len(), 1, "nothing moved");
    }

    #[test]
    fn clear_all_removes_every_row_and_every_audio_artifact() {
        let (dir, mut s) = fresh();
        s.record_take(TakeRecord {
            wav: Some(wav_bytes()),
            ..take("a", 1)
        });
        s.record_take(TakeRecord {
            wav: Some(wav_bytes()),
            ..take("b", 2)
        });
        s.record_take(take("text-only", 3));
        let (removed, audio_failed) = s.clear_all();
        assert_eq!(removed, 3);
        assert_eq!(audio_failed, 0);
        assert!(s.history().is_empty());
        assert!(s.last().is_none(), "the resend slot drains with the store");
        let audio_dir = dir.path().join("dictations.json.audio");
        assert!(
            !fs::read_dir(&audio_dir).unwrap().any(|i| i
                .unwrap()
                .file_name()
                .into_string()
                .is_ok_and(|n| n.ends_with(".wav"))),
            "no wav artifact survives clear-all"
        );
        // the drain is persisted
        assert!(
            DictationStore::for_tests(dir.path().join("dictations.json"))
                .history()
                .is_empty()
        );
    }

    #[test]
    fn clear_all_on_an_empty_store_is_zero() {
        let (_dir, mut s) = fresh();
        assert_eq!(s.clear_all(), (0, 0));
    }

    #[test]
    fn update_transcript_rewords_and_keeps_identity() {
        let (dir, mut s) = fresh();
        let entry = s
            .record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("before polish", now_ms())
            })
            .expect("stored");
        let updated = s
            .update_transcript(
                entry.id,
                "after polish".into(),
                Some("pipeline:redone".into()),
                Some("rc-test999999".into()),
            )
            .expect("updated");
        assert_eq!(updated.id, entry.id, "the id stays");
        assert_eq!(
            updated.created_ms, entry.created_ms,
            "the take keeps its date"
        );
        assert_eq!(updated.audio, entry.audio, "the audio reference stays");
        assert_eq!(updated.text, "after polish");
        assert_eq!(updated.chain.as_deref(), Some("pipeline:redone"));
        let reopened = DictationStore::for_tests(dir.path().join("dictations.json"))
            .last()
            .expect("slot");
        assert_eq!(reopened.text, "after polish", "the rewording is persisted");
    }

    #[test]
    fn update_of_an_unknown_id_is_a_no_op() {
        let (_dir, mut s) = fresh();
        s.record_take(take("only", 1));
        assert!(s.update_transcript(999, "x".into(), None, None).is_none());
        assert_eq!(s.history()[0].text, "only");
    }

    #[test]
    fn deleting_the_head_drains_the_resend_slot() {
        // the tray-sync fact the panel's mutations must produce: the
        // resend read (last()) reflects delete and clear
        let (_dir, mut s) = fresh();
        s.record_take(take("older", 1));
        let head = s.record_take(take("newer", 2)).expect("head");
        assert!(s.last().is_some());
        s.delete_entry(head.id).expect("removed");
        assert_eq!(
            s.last().expect("the older take becomes the slot").text,
            "older"
        );
        s.clear_all();
        assert!(s.last().is_none(), "clear-all drains the slot");
    }

    #[test]
    fn saved_audio_reads_the_wav_and_refuses_honestly() {
        let (dir, mut s) = fresh();
        let entry = s
            .record_take(TakeRecord {
                wav: Some(wav_bytes()),
                ..take("with audio", now_ms())
            })
            .expect("stored");
        let text_only = s.record_take(take("no audio", 2)).expect("stored");
        // a live reference reads back the very bytes the store wrote
        assert_eq!(
            s.saved_audio(entry.id).expect("audio bytes"),
            wav_bytes(),
            "the re-transcribe input is the take's own wav"
        );
        assert_eq!(
            s.saved_audio(text_only.id).unwrap_err(),
            AudioRefusal::NoAudio(text_only.id),
            "a text-only take has nothing to re-run"
        );
        assert_eq!(
            s.saved_audio(999).unwrap_err(),
            AudioRefusal::NoEntry(999),
            "an unknown id refuses as itself"
        );
        // toctou: the file vanishes between the load's existence check and
        // the click — the read refuses visibly, and the dead ref is
        // cleared (and persisted) so the entry reads as audio-less
        let audio_path = dir
            .path()
            .join("dictations.json.audio")
            .join(entry.audio.as_deref().expect("audio name"));
        fs::remove_file(&audio_path).unwrap();
        assert_eq!(
            s.saved_audio(entry.id).unwrap_err(),
            AudioRefusal::FileGone(entry.id)
        );
        assert!(
            s.history()
                .iter()
                .find(|e| e.id == entry.id)
                .expect("entry")
                .audio
                .is_none(),
            "the dead ref is dropped at the refusal"
        );
        assert!(
            DictationStore::for_tests(dir.path().join("dictations.json")).history()[0]
                .audio
                .is_none(),
            "the cleared dead ref is persisted"
        );
    }

    fn set_orphan_mtime(path: &Path, ms: u64) {
        let file = fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open for mtime");
        let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(ms);
        file.set_times(std::fs::FileTimes::new().set_modified(t))
            .expect("mtime");
    }
}
