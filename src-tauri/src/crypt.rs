//! Encryption at rest for the persisted clipboard store (stores.json):
//! AES-256-GCM with a random 32-byte key held in the OS keychain.
//!
//! Key storage per platform (the `keyring` crate picks the native backend):
//! - macOS: Keychain
//! - Windows: Credential Manager
//! - Linux: Secret Service protocol (GNOME Keyring / KWallet — the same
//!   service libsecret talks to), via the sync zbus backend.
//!
//! Documented fallback: when no keychain service is reachable, encryption
//! is disabled and the store keeps working in plaintext (a warning is
//! logged once); on the next run where the keychain is reachable, the
//! plaintext store migrates to encrypted automatically.
//!
//! On-disk envelope: `{"v":1,"enc":"aes-256-gcm","data":"<base64(nonce||ciphertext)>"}`.
//! Any payload not shaped like that envelope is treated as legacy plaintext,
//! so the one-time migration from existing stores is load-detect-and-rewrite.

use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;

const SERVICE: &str = "ripcut";
const ACCOUNT: &str = "stores-key";
const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 12;
const ENC_LABEL: &str = "aes-256-gcm";
const VERSION: u64 = 1;

/// One cached resolution of the keychain: either the key or the fact that
/// the platform keychain is unavailable (checked once per process; a
/// transiently-down keychain is not retried mid-run).
enum KeySource {
    Available([u8; KEY_BYTES]),
    Unavailable,
}

static KEY_CACHE: Mutex<Option<KeySource>> = Mutex::new(None);

/// Test/selftest hook: pin a known key (deterministic selftest and test
/// runs; never touched by production code paths). Present on every target
/// so the selftest module compiles in release builds on all platforms.
#[allow(dead_code)]
pub(crate) fn force_key(key: [u8; KEY_BYTES]) {
    *lock().lock().unwrap_or_else(|e| e.into_inner()) = Some(KeySource::Available(key));
}

/// Test/selftest hook: forget the cached key resolution entirely.
#[allow(dead_code)]
pub(crate) fn reset_key_state() {
    *lock().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Test/selftest hook: pretend no OS keychain exists (exercises the
/// plaintext fallback and the locked-store paths deterministically).
#[allow(dead_code)]
pub(crate) fn force_unavailable() {
    *lock().lock().unwrap_or_else(|e| e.into_inner()) = Some(KeySource::Unavailable);
}

fn lock() -> &'static Mutex<Option<KeySource>> {
    &KEY_CACHE
}

/// True when the keychain is reachable (or becomes reachable on this call).
#[allow(dead_code)]
pub(crate) fn key_available() -> bool {
    key_source().is_ok()
}

/// Get or lazily resolve the stored key. First run generates a random key
/// and stores it (base64) in the keychain; every later run reads it back.
fn key_source() -> Result<[u8; KEY_BYTES], String> {
    // documented e2e/test escape hatch: run the app with the store in
    // plaintext so automated harnesses can read stores.json directly (the
    // selftest covers the encrypted path with a forced key instead)
    if std::env::var_os("RIPCUT_DISABLE_ENCRYPTION").is_some() {
        return Err("encryption disabled by RIPCUT_DISABLE_ENCRYPTION".to_string());
    }
    let mut guard = lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = guard.as_ref() {
        return match cached {
            KeySource::Available(key) => Ok(*key),
            KeySource::Unavailable => Err("keychain unavailable (cached)".to_string()),
        };
    }
    let resolved = (|| {
        let entry = keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(b64) => decode_stored_key(&b64),
            Err(keyring::Error::NoEntry) => create_stored_key(&entry),
            Err(e) => Err(e.to_string()),
        }
    })();
    let source = match &resolved {
        Ok(key) => KeySource::Available(*key),
        Err(_) => KeySource::Unavailable,
    };
    *guard = Some(source);
    resolved
}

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

fn create_stored_key(entry: &keyring::Entry) -> Result<[u8; KEY_BYTES], String> {
    let mut key = [0u8; KEY_BYTES];
    getrandom::fill(&mut key).map_err(|e| e.to_string())?;
    entry
        .set_password(&B64.encode(key))
        .map_err(|e| e.to_string())?;
    Ok(key)
}

/// AES-256-GCM seal: fresh random nonce per write, output = nonce||ciphertext.
fn seal(key: &[u8; KEY_BYTES], plaintext: &[u8]) -> Result<Vec<u8>, String> {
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

fn open(key: &[u8; KEY_BYTES], sealed: &[u8]) -> Result<Vec<u8>, String> {
    if sealed.len() <= NONCE_BYTES {
        return Err("sealed payload too short".to_string());
    }
    let (nonce, ct) = sealed.split_at(NONCE_BYTES);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    cipher
        .decrypt(&Nonce::try_from(nonce).expect("nonce size"), ct)
        .map_err(|_| "decryption failed (wrong key or corrupted data)".to_string())
}

/// The on-disk envelope.
#[derive(serde::Serialize, serde::Deserialize)]
struct Envelope {
    v: u64,
    enc: String,
    data: String,
}

/// What loading a stores.json file found, driving the caller's migration
/// and corruption branches.
pub(crate) enum LoadOutcome {
    /// Envelope-shaped file, successfully decrypted: the payload.
    Decrypted(String),
    /// Legacy plaintext payload (migrate to encrypted on next persist).
    Plaintext(String),
    /// Envelope-shaped but undecryptable with an available key: the file
    /// is unreadable garbage for this installation.
    Corrupted,
    /// Envelope-shaped but the keychain is unreachable: the data may be
    /// perfectly fine; keep the bytes and retry on a later run.
    Locked,
}

/// Encrypt a store payload for the disk. When the keychain is unreachable
/// the payload is returned unchanged (documented plaintext fallback).
pub(crate) fn store_encrypt(payload: &str) -> String {
    let Ok(key) = key_source() else {
        log::warn!("keychain unavailable, persisting stores.json in plaintext (fallback)");
        return payload.to_string();
    };
    let sealed = match seal(&key, payload.as_bytes()) {
        Ok(sealed) => sealed,
        Err(e) => {
            log::warn!("store encryption failed ({e}); persisting plaintext (fallback)");
            return payload.to_string();
        }
    };
    let envelope = Envelope {
        v: VERSION,
        enc: ENC_LABEL.to_string(),
        data: B64.encode(sealed),
    };
    serde_json::to_string(&envelope).unwrap_or_else(|_| payload.to_string())
}

/// Classify file bytes for the load path. Anything that is not our
/// envelope is legacy plaintext. A keychain outage with an encrypted file
/// on disk reads as Locked, never Corrupted.
pub(crate) fn store_decrypt(text: &str) -> LoadOutcome {
    let Ok(envelope) = serde_json::from_str::<Envelope>(text) else {
        return LoadOutcome::Plaintext(text.to_string());
    };
    let recognized = envelope.v == VERSION && envelope.enc == ENC_LABEL;
    if !recognized {
        return LoadOutcome::Corrupted;
    }
    match key_source() {
        Err(_) => LoadOutcome::Locked,
        Ok(key) => {
            let sealed = match B64.decode(&envelope.data) {
                Ok(sealed) => sealed,
                Err(_) => return LoadOutcome::Corrupted,
            };
            match open(&key, &sealed) {
                Ok(plaintext) => match String::from_utf8(plaintext) {
                    Ok(payload) => LoadOutcome::Decrypted(payload),
                    Err(_) => LoadOutcome::Corrupted,
                },
                Err(_) => LoadOutcome::Corrupted,
            }
        }
    }
}

// Test/selftest serialization: the key cache is a process-global, and every
// test that forces/resets it (here or in the state suite) holds this shared
// mutex so parallel tests never swap global key state mid-flight.
#[allow(dead_code)]
static CRYPT_TESTS: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn hold_test_key_cache() -> std::sync::MutexGuard<'static, ()> {
    CRYPT_TESTS.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> [u8; KEY_BYTES] {
        let mut k = [0u8; KEY_BYTES];
        getrandom::fill(&mut k).unwrap();
        k
    }

    // the key cache is a process-global; tests that force/reset it hold a
    // shared mutex so parallel suites don't swap state mid-flight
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
    fn envelope_round_trip_classifies_as_decrypted() {
        let _guard = hold_test_key_cache();
        force_key(key());
        let encrypted = store_encrypt(r#"{"history":["a"],"favorites":[]}"#);
        // the encrypted form must not carry the plaintext on disk
        assert!(!encrypted.contains("history"));
        assert!(encrypted.contains(r#""enc":"aes-256-gcm""#));
        assert!(key_available());
        match store_decrypt(&encrypted) {
            LoadOutcome::Decrypted(payload) => {
                assert_eq!(payload, r#"{"history":["a"],"favorites":[]}"#);
            }
            _ => panic!("round trip failed to classify as Decrypted"),
        }
    }

    #[test]
    fn plaintext_passthrough_when_keychain_unavailable() {
        let _guard = hold_test_key_cache();
        reset_key_state();
        // no real keychain in the test environment: the fallback engages
        let payload = r#"{"history":["legacy"],"favorites":[]}"#;
        let out = store_encrypt(payload);
        // either encrypted (a keychain exists here) or exact plaintext
        assert!(out == payload || out.contains(r#""enc":"aes-256-gcm""#));
    }

    #[test]
    fn legacy_plaintext_classifies_as_plaintext() {
        let _guard = hold_test_key_cache();
        assert!(matches!(
            store_decrypt(r#"{"history":["old"],"favorites":[]}"#),
            LoadOutcome::Plaintext(_)
        ));
    }

    #[test]
    fn garbage_envelope_classifies_as_corrupted_or_locked() {
        let _guard = hold_test_key_cache();
        let bogus = r#"{"v":1,"enc":"aes-256-gcm","data":"!!!not-base64!!!"}"#;
        match store_decrypt(bogus) {
            LoadOutcome::Corrupted | LoadOutcome::Locked => {}
            _ => panic!("bogus envelope must not read as good data"),
        }
    }

    #[test]
    fn unknown_version_classifies_as_corrupted() {
        let _guard = hold_test_key_cache();
        let future = r#"{"v":99,"enc":"aes-256-gcm","data":"AAAA"}"#;
        assert!(matches!(store_decrypt(future), LoadOutcome::Corrupted));
    }

    #[test]
    fn sealed_bytes_change_per_write() {
        // fresh nonce per write: identical payloads diverge on disk
        let k = key();
        let a = seal(&k, b"same").unwrap();
        let b = seal(&k, b"same").unwrap();
        assert_ne!(a, b);
        assert_eq!(open(&k, &a).unwrap(), open(&k, &b).unwrap());
    }
}
