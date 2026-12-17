# Encryption at Rest

`stores.json` is encrypted with AES-256-GCM before it ever touches the disk.
The key is a random 32-byte value held in the OS keychain; the clipboard
history itself never exists in plaintext on the filesystem.

## Key storage

One key per installation, stored under the service `ripcut`, account
`stores-key`, via the `keyring` crate's native backend:

- **macOS** — Keychain (`apple-native` feature).
- **Windows** — Credential Manager (`windows-native` feature).
- **Linux** — Secret Service protocol (`sync-secret-service`, zbus): the
  same service GNOME Keyring and KWallet serve, i.e. the API the `libsecret`
  clients talk to.

## Documented fallback

When no keychain service is reachable at startup, encryption is disabled
gracefully: the store keeps working in plaintext and one warning is logged.
There is no loss of data and no degraded startup; the next run with a
reachable keychain migrates the plaintext store automatically (see below).
This means a headless Linux box without GNOME Keyring/KWallet still works.

## On-disk format

```json
{"v":1,"enc":"aes-256-gcm","data":"<base64(nonce||ciphertext||tag)>"}
```

A fresh random 12-byte nonce is generated for every write; the file has
user-only permissions on unix (`0600`) and is written through the same
atomic temp-file + rename pattern as before encryption. A stale
`stores.json.tmp` holding pre-upgrade plaintext is removed on every load.

## Migration

On the first load after upgrading, a legacy plaintext `stores.json` is
parsed, its items are restored, and the store is immediately re-persisted
encrypted — the plaintext file is gone from disk in the same session.
The migration is one-time, automatic, and non-destructive: a crash mid-way
leaves either the old plaintext file (migrates on next run) or the
encrypted new one.

## Corruption and keychain outage

- **Undecryptable or unparseable store** — the app starts fresh instead of
  crashing, shows a notice in the bezel, and keeps the unreadable bytes as
  `stores.json.corrupt` for diagnosis.
- **Encrypted store + unreachable keychain** — the data is very likely fine,
  so it is parked as `stores.json.locked`, the bezel says so, and the next
  launch where the keychain is reachable restores it automatically (no
  history loss).

## E2E escape hatch

The e2e harnesses read `stores.json` directly as JSON. An app launched
with `RIPCUT_DISABLE_ENCRYPTION=1` keeps the store in plaintext (the
documented fallback path) so the harness can assert on it; the encrypted
round trip itself is covered by the selftest and cargo tests.

## settings.json

The current settings carry no sensitive values (hotkey strings, history
limit, and boolean options), so the file stays plaintext; the same
envelope helper (`crate::crypt`) is the treatment to reuse if a sensitive
setting is ever added.

## Coverage

- `cargo test` — crypt unit tests (round trip, wrong key, fresh per-write
  nonce, envelope classification) and state tests (encrypted round trip,
  plaintext migration leaves no plaintext, corrupted → fresh + notice,
  locked → parked + automatic restore).
- `ripcut --selftest` — the same round trip and corruption chain runs
  headlessly against a forced key.
