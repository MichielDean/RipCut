<div align="center">

<img src="icon.png" alt="RipCut icon" width="96" />

# RipCut

**Your clipboard history, one chord away. Hold Ctrl+Shift, tap V, pick, let go.**
A keyboard-first clipboard manager for developers with hold-a-key dictation — Tauri 2 + Rust + React.

[![Rust](https://img.shields.io/badge/Rust-stable-965722?logo=rust&logoColor=fdf9ef)](https://www.rust-lang.org)
[![Tauri](https://img.shields.io/badge/Tauri-2-a05f1c?logo=tauri&logoColor=fdf9ef)](https://v2.tauri.app)
[![React](https://img.shields.io/badge/React-TS-6d4a1e?logo=react&logoColor=fdf9ef)](https://react.dev)
[![Platform](https://img.shields.io/badge/%20Linux%20%7C%20macOS%20%7C%20Windows-f3e9d6?logoColor=3a2c1c&labelColor=3a2c1c)](https://github.com/MichielDean/RipCut/releases)

<img src="screenshots/demo.gif" alt="RipCut in action: copy a few lines, hold the chord to open the bezel, walk through history with the arrow keys, release to paste" width="640" />

</div>

---

Everything you copy lands in history — and everything you dictate lands
in the dictation history. Both survive restarts and both are encrypted at
rest (AES-256-GCM, key in the OS keychain) — see
[docs/encryption.md](docs/encryption.md).

## Dictate

Hold the dictation hotkey, talk, let go: clean, punctuated text lands in the
app you're focused in. The mic, transcription and cleanup all run on your
hardware — any OpenAI-compatible transcription server on your network
(Speaches, whisper.cpp, …) and optionally any OpenAI-compatible LLM for the
polish pass — so nothing you say reaches a cloud. No account, no telemetry,
no audio on anyone else's disk. Takes land in a local dictation history you
control: copy, re-transcribe, delete; text is kept indefinitely, audio is
pruned after 30 days. Setup is one settings field: your server's URL. Full keys and behavior
in [Use it](#use-it).

## Install

Grab your installer from the
[releases page](https://github.com/MichielDean/RipCut/releases):

- **macOS:** open the `.dmg`, drag RipCut to Applications, then eject the
  disk image — while it stays mounted its volume icon sits on the desktop.
  The installer is signed with a self-issued certificate (RipCut
  Release) so permission grants survive updates; Gatekeeper asks once
  on first launch (right-click → Open).
  Grant permissions: RipCut shows a first-run card with buttons that open the
  **Accessibility** and **Input Monitoring** panes — add RipCut in each list.
  If a list shows no RipCut entry, run
  `tccutil reset Accessibility app.ripcut.desktop`, relaunch, and open the
  panes again.
  Apple Silicon Macs are supported natively; Intel support was retired in
  the macOS 26 era (the last macOS to run on Intel is out of security
  support soon after) and existing Intel installs will not receive any
  updater feed entries (their platform key no longer exists) — grab the
  latest `.dmg` from the releases page manually.
- **Windows:** run the `.exe` setup. SmartScreen warns on first run —
  "More info" → "Run anyway". The setup's finish-page checkbox decides
  the desktop icon and updates honor that choice silently. To set it
  without reinstalling, write the `DesktopIcon` value under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\RipCut`:
  `1` restores a missing icon at the next update, `0` (or no value)
  removes it.
- **Linux:** install the `.deb` or run the `.AppImage`. X11 vs Wayland below.

## Update

Tray icon → Settings → General tab → **Check for updates**, or right-click the
tray icon → **Check for updates…** (the result shows in the Settings window's
status line; an available version installs itself and the app restarts). Or
download the latest installer.

The running version shows in the tray menu (under **RipCut v…**) and beside
the update button in Settings.

## Use it

- Paste normally. Nothing changes.
- **Hold** <kbd>Ctrl/Cmd</kbd>+<kbd>Shift</kbd>, **tap** <kbd>V</kbd> → a
  translucent bezel with your latest copy selected.
- Tap <kbd>V</kbd> again to step back an item.
- Walk with the arrow keys (or the prev/next chord) while holding the chord.
- **Let go** → it pastes where you are.
- **Dictate** with the dictation hotkey (default <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> on
  macOS, <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>D</kbd> elsewhere):
  hold it to talk and release to send polished text into the focused app, or
  switch the trigger to toggle mode in settings. On sessions without a
  global hotkey (Wayland without the portal) the tray menu's **Dictate**
  entry is the trigger: one click starts the take, the same entry — or the
  pill's stop button — stops and sends it. Esc (or the bound cancel
  key) mid-take discards silently; a take with no speech never pastes;
  an unreleased take auto-stops after 5 minutes. Requires a dictation
  server configured in settings (see below). If none is set yet, the pill
  shows "dictation is not configured" and nothing calls the network.
- **Resend the last take**: bind the resend-last-dictation hotkey
  (unbound by default; empty = disabled) and press it to re-paste the
  most recent take into the focused app. The tray's “Resend last
  dictation” entry does the same — enabled whenever a take exists,
  greyed while none does, and re-synced after any panel change
  (delete / clear / re-transcribe).
- **Browse the dictation history**: tray icon → “Dictation history…”.

  The panel lists every take grouped by local calendar day, newest
  first, with each take's cleaned text and time. Per item: **Copy**
  (the cleaned text), **Raw** (the pre-cleanup transcript — present
  when a configured cleanup pass ran and changed the text; the
  dictation server itself returns final text only, so without cleanup
  the raw view shows the cleaned copy labeled as such),
  **Re-transcribe** (re-runs the take's
  saved audio through the configured server — and the configured
  cleanup pass — and rewords the entry;
  buttons grey while it runs, and a failed or missing audio file shows
  an error on the item — one click is one attempt, never a retry loop),
  and the hover ✕ to **delete** the item (its text and its saved audio
  go together). **Clear all** in the header drains everything — the
  first click arms it (“Really clear?”), the second executes. The
  **Show discarded** toggle (off by default; also the <kbd>S</kbd> key)
  reveals the takes that did not deliver (silence-gated, capture
  errors, the discard gesture), with the reason shown as the note.

- While a take is live a dark **dictation pill** floats on your cursor's
  monitor: a mic, a divider, and a live waveform of thin bars that grow
  and brighten with your voice, with a dismiss ✕ at the left. Releasing
  the key (microseconds-to-tens-of-milliseconds after keyup) shrinks the
  pill to a small circle: a spinner while the transcript lands, a green
  ✓ on delivery, gone after a beat. Errors turn red with the reason,
  and a not-responding server keeps a spinner longer (the retry backoff
  runs first; the pill is the cooldown you see — failing again later
  never loops automatically).
  You can click the pill to stop and send, hit the ✕ to discard the
  take (the same cancel path the hotkey uses), or drag it — the drag
  moves it for that take; the next take re-anchors at your Pill
  placement. Everything outside the pill body is click-through, so it
  never blocks the app you are talking into; on Wayland, where
  compositors restrict input regions, the on-pill stop button is the
  dependable cancel.

### Bezel keys

While the chord is held: tap <kbd>V</kbd> again or <kbd>Right</kbd>/<kbd>Down</kbd>
to step back (older), <kbd>Left</kbd>/<kbd>Up</kbd> to step forward, <kbd>1</kbd>–<kbd>9</kbd>
to jump to that exact position (1 = newest). <kbd>F</kbd> toggles history ↔
favorites, <kbd>Shift</kbd>+<kbd>F</kbd> moves the displayed item into favorites,
<kbd>S</kbd> saves it as a Desktop clipping file, <kbd>Shift</kbd>+<kbd>S</kbd> does
the same and removes it from the store. The walk keys are rebindable in
Settings → Clipboard (prev/next chords, walk-back and walk-forward
hotkeys); the arrow keys, <kbd>1</kbd>–<kbd>9</kbd>, <kbd>F</kbd>, <kbd>S</kbd>
and <kbd>Esc</kbd> inside the bezel are fixed.

Releasing the modifiers pastes the selected item; <kbd>Esc</kbd> cancels. The
cancel key is configurable: `Escape` on macOS/Linux, `Space` on Windows
(Ctrl+Shift+Esc belongs to Task Manager). Space always aborts the chord; with
Space bound, plain Space cancels too and Esc does nothing in browse view.
During a live dictation take the cancel gesture — the bound key, in every case
Esc — discards the take silently, globally (bezel open or closed).

### Settings

Tray icon → preferences. Double-click the tray icon or right-click →
**Settings…** (on macOS, clicking the dock icon while every window is closed
opens it too). The window has three tabs — **General** (start-minimized, launch-at-login, check-for-updates with the app version), **Clipboard** (paste,
walk-back and walk-forward hotkeys —
single keys without modifiers are valid binds, e.g. plain <kbd>F5</kbd> — history depth, cancel key,
move-pasted-to-top, exclusion rules) and **Dictation** (dictation hotkey, resend-last hotkey — empty means disabled — trigger mode (hold:
press to talk, release to send — default; toggle: each press flips),
server URL, connection test, model, microphone, dictation history toggle).
The dictation hotkey registers globally on every platform;
macOS asks for microphone access the first time a take starts (denial
degrades to a logged dictation error, not a crash). Changes apply instantly
— no Save button, no restart. Invalid values snap back and show the error.
Window size is remembered live. Hotkeys also live in the settings JSON in the
app config dir (`hotkey` field, e.g. `"Ctrl+Alt+B"`).

Dictation tab settings:

- **Dictation server URL** — the dictation server's root, e.g.
  `http://192.168.1.20:11435`. Empty by default; while it is empty a
  dictation chord shows the "not configured" pill and never calls the
  network. The env var `RIPCUT_DICTATION_ENDPOINT` still overrides dev
  builds, and a URL you set here wins over it.
- **Test dictation connection** — one probe per click: it reads the
  server's health (ready state, model) and its model list. Nothing fires
  while the URL is empty.
- **Pill placement** — where the dictation pill lands on your cursor's
  monitor: Bottom center (default), Bottom left, Bottom right,
  Top center, or Center. Dragging moves the pill for that take only;
  every take re-anchors at this placement.
- **Microphone** — the input device picker (your system's devices).
  System default preselected; picking a device pre-warms its route so
  the next take skips the cold-start stall; the choice persists. A
  device that disappears errors honestly at the next take.
- **Dictation model** — the transcription model the takes request, from
  the server's model list. Server default (empty) until you pick one;
  running **Test dictation connection** fills the picker from the
  server's models. A model that vanishes from the list still shows as
  unavailable (its name stays selectable) and the server reports it at
  the next take.
- **Cleanup server URL** — optional; an OpenAI-compatible LLM base, e.g.
  `http://192.168.1.20:11434/v1` (Ollama's OpenAI endpoint and the
  public OpenAI base both fit). Empty by default: the transcript the
  dictation server returns stands as final and the pass never runs.
  When set, each take's transcript runs through the cleanup server
  after transcription (and through re-transcribe): any failure keeps
  the uncleaned transcript, so a take is never lost to a cleanup
  outage.
- **Test cleanup connection** — one probe per click: `/models` against
  the cleanup server, filling the **Cleanup model** picker (both the
  bare list and the OpenAI envelope shapes parse). The button is dead
  while the URL is empty.
- **Cleanup model** — from the cleanup server's model list; empty =
  the server's own default.
- **Cleanup prompt** — the cleanup's system prompt. Empty = the
  built-in polish default (punctuation and capitalization repaired,
  filler words and spoken self-corrections removed, meaning preserved,
  nothing rewritten). Your own prompt replaces it. The custom
  vocabulary below is appended after either prompt — it never
  overwrites it.
- **Custom names** — names the cleanup corrects to their exact
  spelling when it hears a phonetic near-miss. One field per name:
  hit "Add name" for each one; case duplicates are dropped. Empty =
  nothing sent.
- **Custom dictionary** — corrections the cleanup applies anywhere it
  sees them. Each row is two fields: the left value is the error
  exactly as it sounds, the right value is the correction. The two
  fields store behind the scenes as one line per row (`wrong -> right`),
  so the stored format is unchanged. Empty rows are not sent.

  Both lists ride the cleanup pass — the same call that cleans the
  transcript — so they engage when the cleanup URL is set and need no
  own connection. The lists apply to redo-cleaned takes as well.
- **Keep dictation takes in clipboard history** — off by default (a take
  is a concealed write the capture poller skips); on, takes land in
  history like any paste.

The delivered take never lingers on the clipboard: within a moment of
delivery, the text you copied before dictating returns, so the next
Ctrl+V pastes your own previous content, not the transcript. The take
itself stays reachable in dictation history and (with the setting on)
the clipboard history.

Every dictation take lands in dictation history — delivered takes with
their transcript, non-delivered takes (a bumped trigger, silence, a
capture error) as flagged entries only Show Discarded reveals (with the
reason as the note). Text is kept indefinitely and audio is pruned
after 30 days.

### Dictation history panel keys

When the panel window has focus, <kbd>↓</kbd>/<kbd>↑</kbd> (or clicking) selects a
row and the mutations act on it: <kbd>r</kbd> re-transcribes, <kbd>Delete</kbd>/<kbd>Backspace</kbd>
deletes, <kbd>c</kbd> copies the text, <kbd>a</kbd> arms clear-all (press again to
execute), <kbd>s</kbd> toggles Show Discarded. Modifier chords (Ctrl/Cmd+C,
Ctrl+R…) are untouched.

## Platform notes

- **macOS:** Accessibility permission enables paste-into-app. Dev builds are
  unsigned; expect Gatekeeper friction. The bezel keeps macOS traffic lights
  (top-left, over an invisible title bar) so an open bezel is always closable
  with the standard controls or <kbd>Cmd</kbd>-<kbd>W</kbd>, even when the
  app is stuck.
- **Windows:** SmartScreen may warn on unsigned installers. The borderless
  bezel closes with <kbd>Alt</kbd>+<kbd>F4</kbd>; <kbd>Esc</kbd> hides it
  while the app is responsive.
- **Linux:** X11 is first-class and runs the full chord flow — the bezel
  taps and the release-to-paste behave like the other desktops. Keys reach
  the app through X11's RECORD channel: the chord keeps its global
  registration and every other key is only observed by the app, never
  grabbed. On rare servers without the RECORD extension the app falls back
  to the focused-bezel webview model (release-to-paste still works; the
  bezel keys go through focus again). **Wayland:** shortcuts go through
  xdg-desktop-portal GlobalShortcuts (GNOME 45+, KDE 6+, wlroots) — first
  launch shows a one-time compositor dialog; the bezel header shows the live
  backend. Paste tries `ydotool` (needs `ydotoold` with uinput access),
  then `wtype`, then XWayland. With none available the clipboard write still
  happens and the bezel says so — finish with manual Ctrl+V. Where the
  portal is missing or refuses the bind, the bezel's mode line says
  exactly what runs (for example `wayland · no global hotkeys ·
  dictation: tray/pill button · paste wtype`), and dictation stays fully
  usable: the tray's **Dictate** entry starts and stops a take (same
  button, same dispatch the hotkey paths run), and the on-pill stop
  button is the dependable cancel.

## Development

```sh
npm run build
cd src-tauri && cargo run --release   # frontend is embedded in the binary
```

All suites run in CI. For a quick local check:

```sh
cd src-tauri && cargo test
npm test
```
