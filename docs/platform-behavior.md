# Platform behavior map

The per-OS facts about keyboard streams and paste delivery that the code
contains but no single file states together. Consult this before touching
`keyhook*`, `paste*`, `paste_win*`, or the bezel focus decisions; each fact
is enforced in code and named here only in its shortest form.

## Key stream (what the router sees)

| Platform | Stream source | Notes |
|---|---|---|
| Windows | daemon/low-level hook | Full press/release stream. |
| macOS | `CGEventTap` at HID location | HID location sees the raw stream including synthetic HID posts; a session tap never receives them. Taps are ListenOnly: the callback must do no file I/O — macOS silently disables taps whose callback slows the event stream. Untrusted (non-Accessibility) processes get taps that receive nothing. |
| Linux X11 with RECORD | RECORD extension | No grab or interception; other apps see every key. Keycodes map through the server's keyboard mapping, so custom layouts keep working. |
| Linux X11 without RECORD | `QueryKeymap` modifier watcher | Carries the chord for ctrl-flavoured chords only; Alt-based chords get no release paste. Bezel keys cross the focused webview. |
| Linux Wayland | none | Global keyboard state is private to the compositor. The portal's Return flow (hold → walk → Enter pastes) is the Wayland path. |

Derived focus facts (enforced in `keyhook_linux.rs`, one function each):
`skip_shortcuts_when_visible` — while the bezel is visible, a real key
stream owns every key, so the shortcut source yields (Windows parity); and
`bezel_focus_in_webview` — bezel keys cross the DOM exactly on sessions
without a key stream (Wayland, no-RECORD X11).

## Paste delivery per platform

- **Windows** (`paste_win.rs`): no focus capture or restore; give the OS
  100 ms to settle after the hide, then `SendInput` the four-event Ctrl+V
  into whatever app holds focus. A remembered foreground is the
  stale-window rip that mis-pasted dictation deliveries (PR #333); the
  `dictation-paste-address` e2e beat asserts the current-focus address
  across a bezel interlude. Elevated targets still block input per UIPI.
  GetAsyncKeyState (per-thread, no message loop on the bridge thread);
  GetKeyboardState's table is stale across threads.
- **macOS** (`paste.rs`, `platform.rs`): the osascript process-targeted
  Apple-Events dispatch is the only verified-working channel for granted
  apps; CGEvent variants (HID tap, enigo logical flags, post_to_pid) all
  failed in the e2e target. The paste goes to whatever app the window
  server hands focus to after the app hides itself — no remembered
  snapshot: on CI runners an invisible session re-activates itself every
  few hundred ms. `window.hide()` only orders the window out; macOS keeps
  the app active, so the whole application is hidden. `NSPasteboard`
  readback is logged before declaring success (paste can report Ok yet the
  readback be empty).
- **Linux X11**: enigo paste behaves as before.
- **Linux Wayland** (`platform.rs`): paste injection tries native-Wayland
  emulators (ydotool, wtype) before the XWayland enigo path, because a
  native Wayland window never receives X11 synthetic keys.

## Rationale and deeper quirks

- Every key crosses exactly one dispatcher: `docs/adr/0001-every-key-crosses-one-dispatcher.md`.
- Persistence is encrypted or never written: `docs/adr/0002-the-persisted-store-is-encrypted-or-never-written.md`.
- One paste plan executed on a verified write: `docs/adr/0003-one-paste-plan-executed-on-a-verified-write.md`.
- Accessibility/TCC prompting quirks: module doc in `src-tauri/src/axpanel.rs`.
