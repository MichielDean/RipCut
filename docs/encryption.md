# Encryption at Rest

`stores.json` — and, since the shared crypt module, the dictation store
and its per-take audio — is encrypted with AES-256-GCM before it ever
touches the disk. The key is a random 32-byte value held in the OS
keychain; the clipboard history and every dictation transcript or WAV
never exist in plaintext on the filesystem. Every keyed store is
encrypted or never written: without a usable key, persistence pauses
(in-memory capture continues) and durability resumes on the next save
once the key is usable again. The crypto round trip itself — seal, open,
envelope, key resolution — lives in one module,
`src-tauri/src/crypt.rs`; `src-tauri/src/storefile.rs` (the clipboard
stores) and `src-tauri/src/dictation/store.rs` (transcripts + WAVs) each
drive it with their own file handling.

## Key storage

One key per installation, stored under the service `ripcut`, account
`stores-key`, via the `keyring` crate's native backend:

- **macOS** — Keychain (`apple-native` feature).
- **Windows** — Credential Manager (`windows-native` feature).
- **Linux** — Secret Service protocol (`sync-secret-service`, zbus): the
  same service GNOME Keyring and KWallet serve, i.e. the API the `libsecret`
  clients talk to.

The key resolves once per process (memoized in the `KeyringKeySource`
adapter); a transiently-down keychain is never retried mid-run. A save
with an unavailable key writes nothing — no plaintext file, no sidecar —
and one warning is logged.

## Encryption is required

There is no plaintext write path. When no keychain service is reachable:
the store keeps running on in-memory state, one warning is logged, and
every save silently skips the disk write. The next run with a reachable
keychain migrates any legacy plaintext store automatically (see below).
A headless Linux box without GNOME Keyring/KWallet therefore keeps working,
but its history becomes durable again only when a keychain service
appears.

## On-disk format

```json
{"v":1,"enc":"aes-256-gcm","data":"<base64(nonce||ciphertext||tag)>"}
```

A fresh random 12-byte nonce is generated for every write; the file has
user-only permissions on unix (`0600`) and is written through the atomic
temp-file + rename pattern. A stale `stores.tmp` sidecar (the
`stores.json` path with its extension replaced, per
`path.with_extension("tmp")`) is removed on every
load.

## Migration

On the first load with a usable key, a legacy plaintext store is parsed,
its items are restored, and the store is immediately re-persisted
encrypted — the plaintext file is gone from disk in the same session. The
dictation store migrates the same way and additionally wraps every legacy
plaintext WAV its entries reference (migration rewrites them in place;
`saved_audio` lazily wraps any file that pass misses, so a pre-encryption
install never keeps serving plaintext audio).
The migration is one-time, automatic, and non-destructive: it fails safe
(a crash leaves the old file, which migrates on the next run). Without a
usable key the migration save no-ops and the legacy file sits untouched.

## Corruption and keychain outage

- **Undecryptable or unparseable store** — the app starts fresh instead of
  crashing, shows a notice in the bezel (dictation quietly parks its copy
  as `dictations.json.corrupt`), and keeps the unreadable bytes for
  diagnosis.
- **Encrypted store + unavailable key** — the data is very likely fine,
  so it is parked as `<name>.locked`, the bezel says so, and the next
  launch where the key is reachable restores it automatically (no history
  loss). The same rule covers the audio: a keyless read of an audio
  envelope refuses as *locked* and keeps the entry's audio reference (a
  keyful read decrypts it later), and a failed in-place plaintext-audio
  wrap never drops the reference either — only a truly vanished or proven
  unreadable artifact drops it.

## RIPCUT_STORE_KEY (harness and test escape hatch)

The e2e harnesses assert on store contents. A run launched with
`RIPCUT_STORE_KEY` set to the base64 of exactly 32 bytes fully encrypts
the store with that external key; the harness decrypts every read through
`scripts/e2e/store_read.js` with the same value. Each e2e script
(every e2e driver: `harness/run.mjs` today, the linux and windows scripts until their ports) generates a fresh key
per run. If the variable is set but invalidly encoded, the key resolves
unavailable: persistence pauses and the harness's decrypt reader fails
loudly — no quieter, plaintext path exists.

## settings.json

The current settings carry no sensitive values (hotkey strings, history
limit, and boolean options), so the file stays plaintext; the same
envelope treatment (`src-tauri/src/crypt.rs`) is the one to reuse if a
sensitive setting is ever added.

## Coverage

- `cargo test` — crypt unit tests (seal/open round trips, wrong key,
  fresh per-write nonce, binary envelopes, shape classification) and
  storefile unit tests (round trip, wrong key, encrypted-or-never-written
  save, plaintext migration, corruption, locked parking + automatic
  restore, `0600` chmod) and state tests (persistence round trips of both
  stores, parked corrupt store, parked locked store), plus the dictation
  store tests (never-plaintext transcripts or WAVs, legacy migration
  including audio wrap, keyless persistence pause, locked park +
  restore, wrong-key parking).
- `ripcut --selftest` — the same round trip and corruption chain runs
  headlessly against a fake key source.
- e2e — every store and audio assertion decrypts through
  `scripts/e2e/store_read.js` with the per-run key.
