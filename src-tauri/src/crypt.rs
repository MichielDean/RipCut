//! One deep module owning the secret-at-rest round trip shared by every
//! persisted store: the key source (OS keychain), the AES-256-GCM
//! envelope, and the load classification (plaintext / locked / corrupt).
//!
//! Consumers (`storefile` for clipboard history + favorites, the
//! dictation store for transcripts and WAVs) keep their own file
//! handling; the key and the seal/open machinery live only here, one
//! keychain entry (`ripcut` / `stores-key`) serving every store.
//!
//! The standing invariant across all keyed stores: encrypted or never
//! written — with no usable key nothing is persisted, never plaintext.
//! The key resolves at most once per process (`KeyringKeySource`
//! memoizes); a transiently-down keychain is not retried mid-run, and
//! external `RIPCUT_STORE_KEY` (harness and tests) wins over the
//! keychain.

use std::sync::OnceLock;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;

pub(crate) const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 12;
pub(crate) const ENC_LABEL: &str = "aes-256-gcm";
pub(crate) const VERSION: u64 = 1;

/// How the key source resolved on its one resolution.
#[derive(Clone)]
pub(crate) enum KeyResult {
    Key([u8; KEY_BYTES]),
    Unavailable,
}

/// Where a store's key comes from. Resolves at most once per process (the
/// adapter memoizes); a miss is never retried mid-run.
pub(crate) trait KeySource: Send + Sync {
    fn get_or_create(&self) -> KeyResult;
}

/// The on-disk envelope.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Envelope {
    pub v: u64,
    pub enc: String,
    pub data: String,
}

/// AES-256-GCM seal: fresh random nonce per write, output = nonce||ciphertext.
pub(crate) fn seal(key: &[u8; KEY_BYTES], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let mut nonce = [0u8; NONCE_BYTES];
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let ct = cipher
        .encrypt(&Nonce::try_from(&nonce[..]).expect("nonce size"), plaintext)
        .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(NONCE_BYTES + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub(crate) fn open(key: &[u8; KEY_BYTES], sealed: &[u8]) -> Result<Vec<u8>, String> {
    if sealed.len() <= NONCE_BYTES {
        return Err("sealed payload too short".to_string());
    }
    let (nonce, ct) = sealed.split_at(NONCE_BYTES);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    cipher
        .decrypt(&Nonce::try_from(nonce).expect("nonce size"), ct)
        .map_err(|_| "decryption failed (wrong key or corrupted data)".to_string())
}

/// Encrypt a payload to the envelope JSON, or `None` when no usable key is
/// available: the store is encrypted or never written — the caller skips
/// the file write entirely, in-memory capture continues, and durability
/// resumes on a later save once the key is usable again.
pub(crate) fn encrypt_bytes(keys: &dyn KeySource, payload: &[u8]) -> Option<String> {
    let key: [u8; KEY_BYTES] = match keys.get_or_create() {
        KeyResult::Key(key) => key,
        KeyResult::Unavailable => {
            log::warn!(
                "no usable store key, persistence paused: the store is encrypted or never written"
            );
            return None;
        }
    };
    let sealed = match seal(&key, payload) {
        Ok(sealed) => sealed,
        Err(e) => {
            log::warn!(
                "store encryption failed ({e}); persistence paused: the store is encrypted or never written"
            );
            return None;
        }
    };
    let envelope = Envelope {
        v: VERSION,
        enc: ENC_LABEL.to_string(),
        data: B64.encode(sealed),
    };
    Some(
        serde_json::to_string(&envelope)
            // the fields are a u64, a fixed string and the base64 above:
            // trivially serializable, a failure is a broken build not a
            // runtime shape
            .expect("envelope fields are trivially serializable"),
    )
}

pub(crate) fn encrypt_text(keys: &dyn KeySource, payload: &str) -> Option<String> {
    encrypt_bytes(keys, payload.as_bytes())
}

/// What reading a file's text as our envelope found. `Plain` is the
/// decrypted plaintext; `Locked` means the envelope was well-shaped but
/// the key was unavailable (park-style, restorable on a later run);
/// `Corrupt` means it was envelope-shaped but undecryptable (park-style,
/// diagnostics); `NotEnvelope` means the bytes have other shapes —
/// legacy plaintext is the caller's business.
#[must_use]
#[derive(Debug)]
pub(crate) enum OpenEnvelope {
    Plain(Vec<u8>),
    Locked,
    Corrupt,
    NotEnvelope,
}

/// Classify one file's text through the envelope: shape check first (so a
/// key outage vs corrupt bytes are told apart), then key, then open.
pub(crate) fn open_envelope(keys: &dyn KeySource, text: &str) -> OpenEnvelope {
    let Ok(envelope) = serde_json::from_str::<Envelope>(text) else {
        return OpenEnvelope::NotEnvelope;
    };
    if envelope.v != VERSION || envelope.enc != ENC_LABEL {
        return OpenEnvelope::Corrupt;
    }
    let key = match keys.get_or_create() {
        KeyResult::Key(key) => key,
        KeyResult::Unavailable => return OpenEnvelope::Locked,
    };
    let sealed = match B64.decode(&envelope.data) {
        Ok(sealed) => sealed,
        Err(_) => return OpenEnvelope::Corrupt,
    };
    match open(&key, &sealed) {
        Ok(plaintext) => OpenEnvelope::Plain(plaintext),
        Err(_) => OpenEnvelope::Corrupt,
    }
}

// ── key adapters ────────────────────────────────────────────────────────

/// Production key source: the OS keychain (service `ripcut`, account
/// `stores-key` via the `keyring` crate), generating a key on first miss.
/// Resolution is memoized once per process — a transiently-down keychain
/// is not retried mid-run.
pub(crate) struct KeyringKeySource {
    resolved: OnceLock<KeyResult>,
}

impl KeyringKeySource {
    pub(crate) fn new() -> Self {
        Self {
            resolved: OnceLock::new(),
        }
    }
}

impl KeySource for KeyringKeySource {
    fn get_or_create(&self) -> KeyResult {
        self.resolved.get_or_init(resolve_once).clone()
    }
}

/// Resolve the store key once: an external `RIPCUT_STORE_KEY` wins (see
/// its doc), otherwise the OS keychain.
fn resolve_once() -> KeyResult {
    extern_store_key().unwrap_or_else(keychain_key)
}

/// External key for harnesses and tests: set `RIPCUT_STORE_KEY` to the
/// base64 of exactly 32 bytes and the process encrypts every keyed store
/// fully with it (stores stay encrypted at rest; the harness decrypts
/// with the same run key — see scripts/e2e/store_read.js). Set but
/// invalidly encoded resolves to unavailable: the reader then fails
/// loudly at the decryption step instead of silently reading stale
/// plaintext.
fn extern_store_key() -> Option<KeyResult> {
    let value = std::env::var_os("RIPCUT_STORE_KEY").map(|v| v.to_string_lossy().into_owned())?;
    match decode_stored_key(&value) {
        Ok(key) => Some(KeyResult::Key(key)),
        Err(e) => {
            log::error!(
                "RIPCUT_STORE_KEY unusable for this run ({e}); persistence paused until the variable is fixed"
            );
            Some(KeyResult::Unavailable)
        }
    }
}

/// Get or lazily resolve the keychain-stored key. First run generates a
/// random key and stores it (base64) in the keychain; every later run
/// reads it back. A keychain miss resolves (and stays, per-process) to
/// persistence paused: the store is encrypted or never written.
fn keychain_key() -> KeyResult {
    // the shared key contract: every keyed store — the clipboard stores
    // in storefile.rs and the dictation store — resolves through this one
    // entry; a new store reaching for its own account would silently
    // double the keys and break the shared-key reuse
    const SERVICE: &str = "ripcut";
    const ACCOUNT: &str = "stores-key";
    let resolved = (|| {
        let entry = keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(b64) => decode_stored_key(&b64),
            Err(keyring::Error::NoEntry) => create_stored_key(&entry),
            Err(e) => Err(e.to_string()),
        }
    })();
    match resolved {
        Ok(key) => KeyResult::Key(key),
        Err(_) => KeyResult::Unavailable,
    }
}

fn create_stored_key(entry: &keyring::Entry) -> Result<[u8; KEY_BYTES], String> {
    let mut key = [0u8; KEY_BYTES];
    getrandom::fill(&mut key).map_err(|e| e.to_string())?;
    entry
        .set_password(&B64.encode(key))
        .map_err(|e| e.to_string())?;
    Ok(key)
}

/// Decode a user-supplied (base64) key into the expected 32 bytes.
fn decode_stored_key(b64: &str) -> Result<[u8; KEY_BYTES], String> {
    let raw = B64
        .decode(b64.trim())
        .map_err(|e| format!("stored key not base64: {e}"))?;
    let key: [u8; KEY_BYTES] = raw
        .as_slice()
        .try_into()
        .map_err(|_| format!("stored key is {} bytes, expected {KEY_BYTES}", raw.len()))?;
    Ok(key)
}

/// Test and selftest fake key source: always resolves to one fixed key, or
/// to `Unavailable` ([`FakeKey::gone`]). Ships outside `#[cfg(test)]` so
/// the `--selftest` build chain uses the same deterministic path as the
/// unit tests; production wiring never constructs it.
pub(crate) struct FakeKey(Option<[u8; KEY_BYTES]>);

impl FakeKey {
    /// Always resolves to `key`.
    pub(crate) fn with(key: [u8; KEY_BYTES]) -> Self {
        Self(Some(key))
    }

    /// Always resolves `Unavailable`: exercises the persistence-pause and
    /// the locked-store paths deterministically. Only the test builds
    /// construct it; kept next to `with` so the fake stays whole.
    #[allow(dead_code)]
    pub(crate) fn gone() -> Self {
        Self(None)
    }

    /// A deterministic 32-byte key derived from a path or label, so two
    /// keyed surfaces over the same file agree on the key by construction
    /// (the test helpers build one fake key per temp path).
    pub(crate) fn derived_from(seed: &str) -> [u8; KEY_BYTES] {
        use std::hash::{Hash, Hasher};
        let mut state = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            seed.hash(&mut hasher);
            hasher.finish()
        };
        // xorshift64 keyed by the seed hash: stable within one process
        // (std's DefaultHasher keys are randomized per process), never
        // used for anything sensitive (fakes only)
        std::array::from_fn(move |_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
    }
}

impl KeySource for FakeKey {
    fn get_or_create(&self) -> KeyResult {
        match self.0 {
            Some(key) => KeyResult::Key(key),
            None => KeyResult::Unavailable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> [u8; KEY_BYTES] {
        let mut k = [0u8; KEY_BYTES];
        getrandom::fill(&mut k).unwrap();
        k
    }

    #[test]
    fn seal_open_round_trip() {
        let k = key();
        let sealed = seal(&k, b"hello stores").unwrap();
        assert_eq!(open(&k, &sealed).unwrap(), b"hello stores");
    }

    #[test]
    fn wrong_key_never_decrypts() {
        let sealed = seal(&key(), b"secret history").unwrap();
        assert!(open(&key(), &sealed).is_err());
    }

    #[test]
    fn sealed_bytes_change_per_write() {
        let k = key();
        let a = seal(&k, b"same").unwrap();
        let b = seal(&k, b"same").unwrap();
        assert_ne!(a, b);
        assert_eq!(open(&k, &a).unwrap(), open(&k, &b).unwrap());
    }

    #[test]
    fn binary_payloads_round_trip_through_the_envelope() {
        let k = key();
        // a WAV header is not utf8 through the middle; the envelope must
        // carry it unharmed
        let payload: Vec<u8> = (0u8..=255).collect();
        let sealed_str = encrypt_bytes(&FakeKey::with(k), &payload).unwrap();
        match open_envelope(&FakeKey::with(k), &sealed_str) {
            OpenEnvelope::Plain(opened) => assert_eq!(opened, payload),
            other => panic!("expected Plain, got {other:?}"),
        }
    }

    #[test]
    fn envelope_shapes_classify() {
        let k = key();
        let sealed_str = encrypt_bytes(&FakeKey::with(k), br#"{"data":1}"#).unwrap();
        // not envelope-shaped at all: legacy plaintext is the caller's call
        assert!(matches!(
            open_envelope(&FakeKey::with(k), "plain old json"),
            OpenEnvelope::NotEnvelope
        ));
        // envelope-shaped but keyless: locked, restorable
        assert!(matches!(
            open_envelope(&FakeKey::gone(), &sealed_str),
            OpenEnvelope::Locked
        ));
        // envelope-shaped, wrong key or wrecked bytes: corrupt
        let wrecked = format!(r#"{{"v":1,"enc":"aes-256-gcm","data":"{}"}}"#, {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(b"too short")
        });
        assert!(matches!(
            open_envelope(&FakeKey::with(k), &wrecked),
            OpenEnvelope::Corrupt
        ));
    }
}
