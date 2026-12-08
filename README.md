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
- [x] Bezel UI (translucent, blurred, highlighted selection)
- [x] Background clipboard watcher with dedupe (text)
- [x] Tray icon with Show/Quit
- [ ] Configurable hotkey (currently hard-coded Cmd/Ctrl+Shift+V)
- [ ] Favorites store (Flycut's `F`/`Shift+F` bezel behavior)
- [ ] Save clipping to file (Flycut's `S` key)
- [ ] Image / file capture, rich-format restore
- [ ] Wayland fallback paths (X11 is the current Linux target)
- [ ] Windows/macOS smoke tests (developed on Linux first for the toolchain)

## Development

```sh
npm install
npm run tauri dev      # runs vite + the Rust shell
npx tauri icon icon.png   # regenerate platform icons after changing icon.png
```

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
