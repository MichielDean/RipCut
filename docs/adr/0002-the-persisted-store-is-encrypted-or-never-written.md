# ADR 0002: The persisted store is encrypted or never written

## Status

Accepted (2026-12-17)

## Context

The store file holds the full clipboard history — text where passwords, API
tokens, and one-time codes concentrate. The first pass (#56) encrypted it with
a key from the OS keychain, but three consequences of that design were
troubling when revisited:

- the plaintext fallback: when no key resolved, `save` silently wrote the
  store as plaintext (documented, and exploited by the e2e env hatch);
- the key source was a process global with test-only force hooks; every
  persistence test choreographed one shared mutex;
- the store-file lifecycle (park, migrate, sidecar, notices) was split
  between two modules, with the corrupt-branch duplicated.

The alternatives considered: matching Flycut (plaintext plist, optional
wipe-on-quit), and session-only history (nothing on disk, no key at all). Both
put every captured password and token readable on disk, or lose all history
across a restart.

## Decision

The store file is **always encrypted, or persistence pauses and nothing is
written**. There is no plaintext path on disk: not the store, not the temp
sidecar, not any fallback. When no usable key exists, capture continues in
memory and durability resumes when a key returns. A pre-existing legacy
plaintext file loads, and is rewritten encrypted only once a key returns; it
sits untouched otherwise.

One `storefile` module owns the whole round trip behind a small interface:
`load() -> Verdict` and `save(&Snapshot)`, with a closed five-verdict set
(Fresh / Loaded / Migrated / ParkedLocked / ParkedCorrupt) each carrying its
user notice. `load()` renames files (parking, locked-restore, self-executing
migration) — that is part of its documented interface. Hydration, image-cache
wiring, and pruning stay with the store-pair side.

The key source is an injected `KeySource::get_or_create()` with adapters:
the OS keychain in production (memoized once per process, never retried
mid-run), an explicit external key (`RIPCUT_STORE_KEY`) for harnesses and
tests, and fakes in tests. The old global key cache and force hooks are
deleted, not replaced.

A session-only mode (memory-only key, nothing durable) would follow Flycut's
wipe-on-quit level-0 mode; it is deliberately unbuilt — the module's adapter
seam keeps that path open without changes to the round trip.

## Consequences

- No plaintext store exists at rest: backup copies, synced home folders, and
  disk-reading processes cannot read history.
- A temporarily broken keychain pauses persistence instead of degrading to
  plaintext; entries captured during the pause are not durable across restarts.
- All verdicts (park, corrupt, restore, migration) are tested through one
  interface with injected fakes — no shared mutex, tests run in parallel.
- Harnesses read the store by decrypting with a known run key; the store the
  harness observes is exactly the bytes a user's app would write.
- A passphrase- or memory-keyed future is one additional `KeySource` impl.
- Known cost, accepted: the keychain is a runtime dependency whose
  unavailability changes behavior (persistence pause), surfaced to the user.
