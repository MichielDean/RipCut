# Version 1.0 Checklist

Scope decision (2026-12-16): 1.0 ships the four core gaps that close the bar against
the established desktop clipboard managers, on all three platforms (macOS, Windows,
Linux). Sync, scripting, tabs, inline editing, and file/RTF capture are explicitly
out of scope for 1.0.

Competitive baseline: the established bezel-style managers ship favorites,
save-to-Desktop, delete and persistent searchable history incl. images — our
differentiators are three-platform paste-back plus signed auto-update.

## In scope

### 1. Per-item delete shortcut
- Bind Delete/Backspace in the bezel to the selected item (established-manager parity).
- Deletes from the active store only; image-backed items GC their PNG file.
- Guard: no-op on empty selection; works in search mode after matches re-clamp.

### 2. HTML / rich-text capture
- Capture alternate clipboard flavors (text/html first, RTF as best-effort fallback) alongside text.
- Image capture path unchanged; entries with an HTML flavor render as plain text in the bezel (preview), paste-back restores the rich format where the OS supports it.
- Dedupe: an entry whose text matches an existing entry's plain text but carries HTML
  replaces it (richer flavor wins) instead of duplicating.
- Per-platform acceptance: macOS (pasteboard rich flavors), Windows (CF_HTML), Linux/X11 (text/html, Wayland best-effort).

### 3. Password / exclusion rules
- Skip capture when the source app/process matches a configurable exclusion list
  (established-manager parity: regex on content, optionally scoped to process name).
- Ship defaults covering the major password managers (1Password, Bitwarden, KeePassXC,
  Apple Passwords) and honor the `ExcludeClipboardContentFromMonitorProcessing` /
  Clipboard Viewer Ignore conventions where present.
- Settings page: add the exclusion list editor.

### 4. Encryption at rest
- Encrypt `stores.json` (and settings containing sensitive values) with a key stored
  in the OS keychain: Keychain (macOS), DPAPI/credential manager (Windows), libsecret (Linux) with a documented fallback.
- One-time migration of existing plaintext stores on load; corrupted/undecryptable
  store starts fresh with a user-visible notice instead of crashing.

## Test with confidence (ship gate)

Each item below is verified on the real binary on the real platform — e2e runs via the
existing CI matrix plus manual confirmation of paste-back into real apps:

- [ ] macOS: paste-back into at least Safari, VS Code, and a terminal; Accessibility flow; pasteboard privacy gate.
- [ ] Windows: hookdaemon paste-back into Explorer, VS Code, browser; foreground restore; exclusion of a password manager copy.
- [ ] Linux/X11: paste-back via enigo. Linux/Wayland: portal shortcut registration + ydotool/wtype path, documented fallback chip.
- [ ] Delete, favorites, save-to-Desktop flows exercised headlessly via `--selftest` plus manual keyboard runs.
- [ ] HTML capture round-trip: copy from a browser, paste into a rich-text editor with formatting intact.
- [ ] Encrypted store round-trip: kill/restart the app, history intact, no plaintext `stores.json` on disk.
- [ ] Auto-update: signed artifact installs over the previous release via the updater feed on all three platforms.
- [ ] Version bumped to 1.0.0, release tagged through the release-tag workflow.

## Explicitly out of 1.0
Device sync, scripting/CLI API, tabs, inline editing of entries, file-list and RTF
capture, multi-entry stack paste.
