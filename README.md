<div align="center">

<img src="icon.png" alt="RipCut icon" width="96" />

# RipCut

**Hold the chord, tap to cycle, release to paste.**
A keyboard-first cross-platform clipboard manager for developers — walnut and parchment, Tauri 2 + Rust + React.

[![Rust](https://img.shields.io/badge/Rust-stable-965722?logo=rust&logoColor=fdf9ef)](https://www.rust-lang.org)
[![Tauri](https://img.shields.io/badge/Tauri-2-a05f1c?logo=tauri&logoColor=fdf9ef)](https://v2.tauri.app)
[![React](https://img.shields.io/badge/React-TS-6d4a1e?logo=react&logoColor=fdf9ef)](https://react.dev)
[![Platform](https://img.shields.io/badge/%20Linux%20%7C%20macOS%20%7C%20Windows-f3e9d6?logoColor=3a2c1c&labelColor=3a2c1c)](https://github.com/MichielDean/RipCut/releases)

</div>

---

Clipboard history is encrypted at rest (AES-256-GCM, key in the OS
keychain) — see [docs/encryption.md](docs/encryption.md) for the details,
the Linux keychain fallback and the corruption behavior.

## Install

Download the installer for your platform from the
[releases page](https://github.com/MichielDean/RipCut/releases):

- **macOS:** open the `.dmg`, drag RipCut to Applications. Grant Accessibility
  permission when prompted — it is needed to paste into other apps. The
  installer is self-signed, so Gatekeeper asks you to confirm the first launch
  (right-click → Open, or allow it in System Settings → Privacy & Security).
- **Windows:** run the `.exe` setup (an `.msi` is also available). SmartScreen
  may warn on first run — choose "More info" → "Run anyway".
- **Linux:** install the `.deb` package, or run the `.AppImage`.
  See Platform notes below for X11 vs Wayland behavior.

## Update

The app self-updates: tray icon → Settings → **Check for updates** downloads
the newest release, verifies its signature, and installs it. You can also just
grab the latest installer from the releases page.

## Use it

- Normal <kbd>Ctrl</kbd>/<kbd>Cmd</kbd>+<kbd>V</kbd> works exactly like always.
- **Hold** <kbd>Ctrl/Cmd</kbd>+<kbd>Shift</kbd> and **tap** <kbd>V</kbd> → a
  semi-transparent bezel appears with the newest clipboard item selected.
- Tap <kbd>V</kbd> again (still holding the chord) → step back one position.
- **Release** the modifiers → the selected item pastes into the app you were in.

Copy anything to your clipboard (text) and it lands in the history
automatically. History and favorites survive restarts.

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

The cancel key is configurable in settings: `Escape` (default on
macOS/Linux) or `Space` (default on Windows — Ctrl+Shift+Esc belongs to
Task Manager). Space always aborts the chord regardless of the binding;
with Space bound, the plain space key cancels too and Esc in browse view
does nothing.

### Settings

A preferences window is available from the tray icon: press-to-record hotkey
inputs (separate main, prev, next chord strings), a cancel-key selector
(escape or space), a move-pasted-to-top toggle, a launch-at-login toggle,
and exclusion rules. The window is resizable with a larger default size, and
your chosen size is remembered live as you resize — it is a setting like any
other, restored the next time the window opens. Every field applies the moment its value is complete (a hotkey on recording finish,
a toggle or limit on change, rules on leaving the editor) — no Save button,
no restart. A change that cannot persist (a failed write, an invalid regex or
hotkey) is rejected before it goes live: the field snaps back and the error
shows in the window. The hotkey also lives in the settings JSON in the
app config dir (`hotkey` field, e.g. `"Ctrl+Alt+B"`).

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
