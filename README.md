# RipCut

A cross-platform clipboard manager inspired by [Flycut](https://github.com/Termit/Flycut)
(and its ancestor [Jumpcut](https://github.com/snark.github.io)), built with
Tauri 2 + Rust + React.

## The interaction (the reason this exists)

- Normal `Ctrl/Cmd+V` works exactly like always.
- **Hold** `Ctrl/Cmd+Shift` and **tap** `V` → a semi-transparent bezel appears
  with the newest clipboard item selected.
- Tap `V` again (still holding the chord) → step back one position.
- **Release** the modifiers → the selected item pastes into the app you were in.
- `1`–`9`/`0` jump to that history position while the bezel is open.
- `Esc` cancels.

## Status

- [x] Cycling chord (global shortcut → show/cycle, modifier release → paste)
- [x] Bezel UI (translucent, blurred, highlighted selection, yellow tint for favorites)
- [x] Background clipboard watcher with dedupe (text)
- [x] **Configurable hotkey** — settings JSON at the app config dir (`hotkey` field,
      e.g. `"Ctrl+Alt+B"`); change takes effect live via the settings command
- [x] **Favorites store** — `F` switches store in the bezel, `Shift+F` moves the
      displayed item to favorites (Flycut parity)
- [x] **Save to file** — `S` writes the displayed item to `~/Desktop/Clipping
      <timestamp>.txt`; `Shift+S` also removes it from the store
- [x] **Persistence** — history + favorites survive restarts (JSON in the app data dir)
- [x] Number keys 1–9/0 jump to a position; Esc cancels
- [x] **Preferences window** — press-to-record hotkey inputs (separate main,
      prev, next chord strings), move-pasted-to-top toggle, live-apply
- [ ] Image / file capture, rich-format restore
- [x] Wayland fallback paths (portal global shortcuts; paste via ydotool/wtype
      on Wayland, enigo on X11 — see Platform notes)
- [ ] macOS/Windows smoke tests (compiled and unit-tested on Linux; needs hands-on runs)
- [ ] Distribution signing and notarization (releases are self-signed; Gatekeeper/SmartScreen warn on first run)
- [x] In-app updates and system tray

## The bezel keys

| Key | Action |
|---|---|
| chord repeat (`Ctrl/Cmd+Shift+V`) | step back one position |
| prev / next chord (configurable) | step back / forward one position |
| release modifiers | paste the selected item |
| `1`–`9`, `0` | jump to that position (0 = 10th) |
| `F` | toggle history ↔ favorites (favorites is yellow-tinted) |
| `Shift+F` | move displayed item to favorites |
| `S` | save displayed item as a Desktop clipping file |
| `Shift+S` | same + remove from store |
| `Esc` | cancel |


## Releases

Installers for macOS, Windows and Linux are on the
[releases page](https://github.com/MichielDean/RipCut/releases). Installed
apps self-update: Settings → **Check for updates** pulls the newest release,
verifies its signature, and installs it.

## Development

The frontend is embedded into the binary (`custom-protocol` is always on), so
the dev loop is build the frontend, then run the Rust shell:

```sh
npm run build
cd src-tauri && cargo run --release
npx tauri icon icon.png   # regenerate platform icons after changing icon.png
```

`scripts/test-machine.sh` syncs the working tree to a test machine and runs it
there; `scripts/test-all.sh` runs the full local gate.

Rust unit tests:

```sh
cd src-tauri && cargo test
```

## Platform notes

- **macOS:** granting Accessibility permission enables paste-into-app. The app
  is unsigned in dev builds; expect Gatekeeper friction outside the App Store.
- **Windows:** SmartScreen may warn for unsigned installers.
- **Linux:** X11 first-class via the global-hotkey plugin and enigo.
  **Wayland:** the app detects the display session at runtime. Global
  shortcuts go through the xdg-desktop-portal GlobalShortcuts interface
  (GNOME 45+, KDE 6+, wlroots portals) — first launch shows a one-time
  compositor dialog to confirm the chords; the bezel header shows which
  backend is live. Paste injection tries `ydotool` (needs `ydotoold` running
  with uinput access), then `wtype` (wlroots compositors), then the XWayland
  enigo path; with none available the clipboard write still happens and the
  bezel says so — a manual Ctrl+V completes the paste. Known limitations: the
  portal requires a desktop that implements the interface, and ydotool/wtype
  are user-level helpers the OS does not ship by default.
