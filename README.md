<div align="center">

<img src="icon.png" alt="RipCut icon" width="96" />

# RipCut

**Your clipboard history, one chord away. Hold Ctrl+Shift, tap V, pick, let go.**
A keyboard-first clipboard manager for developers — Tauri 2 + Rust + React.

[![Rust](https://img.shields.io/badge/Rust-stable-965722?logo=rust&logoColor=fdf9ef)](https://www.rust-lang.org)
[![Tauri](https://img.shields.io/badge/Tauri-2-a05f1c?logo=tauri&logoColor=fdf9ef)](https://v2.tauri.app)
[![React](https://img.shields.io/badge/React-TS-6d4a1e?logo=react&logoColor=fdf9ef)](https://react.dev)
[![Platform](https://img.shields.io/badge/%20Linux%20%7C%20macOS%20%7C%20Windows-f3e9d6?logoColor=3a2c1c&labelColor=3a2c1c)](https://github.com/MichielDean/RipCut/releases)

</div>

---

Everything you copy lands in your history automatically. Favorites and history survive restarts. History is encrypted at rest (AES-256-GCM, key in the OS keychain) — details in [docs/encryption.md](docs/encryption.md), including the Linux keychain fallback and corruption behavior.

## Install

Grab the installer for your platform from the
[releases page](https://github.com/MichielDean/RipCut/releases):

- **macOS:** open the `.dmg`, drag RipCut to Applications. Grant Accessibility
  permission when prompted — pasting into other apps needs it. The installer
  is self-signed, so Gatekeeper asks once on first launch (right-click →
  Open, or allow it in System Settings → Privacy & Security).
- **Windows:** run the `.exe` setup (`.msi` also available). SmartScreen may
  warn on first run — "More info" → "Run anyway".
- **Linux:** install the `.deb`, or run the `.AppImage`.
  See Platform notes for X11 vs Wayland behavior.

## Update

RipCut updates itself: tray icon → Settings → **Check for updates**. Or just
download the latest installer.

## Use it

- Paste like you always do. Nothing changes.
- **Hold** <kbd>Ctrl/Cmd</kbd>+<kbd>Shift</kbd>, **tap** <kbd>V</kbd> → a
  translucent bezel pops up with your latest copy selected.
- Tap <kbd>V</kbd> again to step back an item.
- **Let go** → the selected item pastes where you are.

### Bezel keys

| Key | Action |
|---|---|
| <kbd>Ctrl/Cmd</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> (chord repeat) | step back one position |
| prev / next chord (configurable) | step back / forward one position |
| release modifiers | paste the selected item |
| <kbd>Left</kbd> / <kbd>Up</kbd> | step back one position |
| <kbd>Right</kbd> / <kbd>Down</kbd> | step forward one position |
| <kbd>1</kbd>–<kbd>9</kbd>, <kbd>0</kbd> | jump to that position (0 = 10th) |
| <kbd>F</kbd> | toggle history ↔ favorites (favorites is yellow-tinted) |
| <kbd>Shift</kbd>+<kbd>F</kbd> | move displayed item to favorites |
| <kbd>S</kbd> | save displayed item as a Desktop clipping file |
| <kbd>Shift</kbd>+<kbd>S</kbd> | same + remove from store |
| <kbd>Esc</kbd> | cancel |

The cancel key is configurable: `Escape` (default on macOS/Linux) or `Space`
(default on Windows — Ctrl+Shift+Esc belongs to Task Manager). Space always
aborts the chord regardless of the binding; with Space bound, plain Space
cancels too and Esc does nothing in browse view.

### Settings

Open the preferences window from the tray icon. Set hotkeys (main, prev,
next), the cancel key, move-pasted-to-top, launch-at-login, and exclusion
rules. Every change applies instantly — no Save button, no restart. Invalid
values (a bad regex or hotkey, a failed write) are rejected before they apply:
the field snaps back and shows the error. The window is resizable and your
size is remembered live. Hotkeys also live in the settings JSON in the app
config dir (`hotkey` field, e.g. `"Ctrl+Alt+B"`).

## Platform notes

- **macOS:** Accessibility permission enables paste-into-app. Dev builds are
  unsigned; expect Gatekeeper friction outside the App Store.
- **Windows:** SmartScreen may warn on unsigned installers.
- **Linux:** X11 is first-class via the global-hotkey plugin and enigo.
  **Wayland:** the app detects your session at runtime. Global shortcuts go
  through the xdg-desktop-portal GlobalShortcuts interface (GNOME 45+,
  KDE 6+, wlroots portals) — first launch shows a one-time compositor
  dialog to confirm the chords; the bezel header shows which backend is
  live. Paste injection tries `ydotool` (needs `ydotoold` running with
  uinput access), then `wtype` (wlroots compositors), then the XWayland
  enigo path. With none available the clipboard write still happens and the
  bezel says so — a manual Ctrl+V completes the paste.

## Development

The frontend is embedded into the binary (`custom-protocol` is always on), so
the dev loop is build the frontend, then run the Rust shell:

```sh
npm run build
cd src-tauri && cargo run --release
npx tauri icon icon.png   # regenerate platform icons after changing icon.png
```

All suites run in GitHub Actions on every push/PR. `cargo test` and the
headless selftest are fine for a quick local check:

```sh
cd src-tauri && cargo test
```
