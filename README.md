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
- [ ] Wayland fallback paths (X11 is the current Linux target)
- [ ] macOS/Windows smoke tests (compiled and unit-tested on Linux; needs hands-on runs)
- [x] **In-app updates** — signed updater (v0.2.0+), Settings page check
- [x] **Tray icon** — Show / Settings / Clear history / Quit menu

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

Get v0.2.0 installers from the [releases page](https://github.com/MichielDean/RipCut/releases):
`.dmg` (macOS), `setup.exe` / `.msi` (Windows), `.deb` / `.AppImage` (Linux).

In-app updates are signed and verified: Settings → **Check for updates**
downloads the new version, verifies it against the app's embedded public key,
installs, and restarts. Updates apply for the macOS app, Windows NSIS installs,
and Linux AppImages; MSI and deb installs update by re-downloading.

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
- **Linux:** X11 first-class. Wayland global shortcuts/paste differ per desktop
  environment and are a tracked gap.
