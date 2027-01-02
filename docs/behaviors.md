# Behavior manifest

The user-visible behaviors of RipCut, stated as outcomes a person can
observe on each platform. This is the contract the suites assert against:
an e2e leg or unit test cites behavior IDs from here; a behavior without a
citation is an untested behavior. `docs/platform-behavior.md` records the
per-OS implementation facts beneath these contracts; ADRs record the
design decisions. Assertions derive from this file, and behavior
statements evolve in the same change as the assertions they justify.

Coverage citation formats: `e2e:<leg>` (a leg in `scripts/e2e/scenarios.mjs`
or a beats driver), `unit:<module>` (Rust or TS tests in that module),
`—` means no coverage today.

## Capture & history

- **B01** Copying text in any app results in it appearing as the newest
  clipping. → `e2e:captureText`
- **B02** Copying an image results in it appearing, viewable as rendered
  content. → `e2e:imageCapture`
- **B03** Copying content identical to an existing clipping does not
  duplicate it; the existing entry moves to newest per the dedupe rule.
  → `e2e:dedupeCap`
- **B04** History never exceeds the configured limit; the oldest entries
  fall off. → `e2e:dedupeCap` (cap assertion rides the dedupe beat)
- **B05** Content matching an exclusion rule is not captured — content
  regex rules wherever it appears, process-scoped rules from that source,
  the default password-manager set pre-installed. → `unit:exclusions`
- **B06** Pasting moves a clipping to the top only when
  move-pasted-to-top is enabled. → **gap**
- **B07** History and images survive an app restart. → **gap** (e2e owns
  the restart primitive via dictation beats but no leg asserts survival)
- **B08** A corrupted or hand-edited store never corrupts the user's
  remaining data: lenient reads clamp or drop the bad entry and rewrite
  a valid file. → `unit:storefile`, `unit:lenient_window_size`

## Bezel & paste

- **B09** Pressing the open hotkey opens the bezel over the current
  focus. → `e2e:bezelOpen`
- **B10** Walking (prev/next) moves selection and renders its content;
  the counter receipt advances in step. → `e2e:walk`,
  `e2e:uiRenders` (counter contract)
- **B11** Typing in the bezel filters clippings by substring. →
  `e2e:searchPaste`
- **B12** Paste delivers the selected clipping to the target app the
  user was in, with the bezel not stealing or retaining focus, and
  target-visible text/bytes match the clipping exactly. →
  `e2e:roundTrip`, `e2e:uiRenders` (content receipt)
- **B13** Pasting an image delivers the image, readable back from the
  target. → **gap**
- **B14** The cancel key during walk/bezel disarm a pending paste; the
  target receives nothing. → `e2e:cancelPaste`
- **B15** RipCut never pastes into itself. → `e2e:selfPasteGuard`
- **B16** The resend hotkey re-delivers the most recent clipping without
  opening the bezel, and yields under an active dictate take like the
  paste arm. → **gap**
- **B17** Elevated (admin) target windows on Windows report the paste
  limitation rather than silently failing. → **gap**

## Dictation

- **B18** The dictate hotkey in hold mode records while held; release
  stops and transcribes. Tap mode toggles on each press; toggle mode
  toggles per mode string — one mode, chosen in settings, drives the
  gesture on every platform. → `e2e:dictation-beats` (mode beats)
- **B19** While recording, the pill shows mic level movement; on stop it
  shows the transcription states through to completion or error, and the
  user can dismiss terminal states. → `e2e:pill-beats`, `unit:pill`
- **B20** Completed dictation text lands in the target app as if pasted,
  under the same focus contract as B12 — regardless of which bezel-adjacent
  surface is active. → **gap** (the regression class of PR #333)
- **B21** Cancelled dictation leaves nothing in the target app and hides
  the pill. → **gap**
- **B22** Dictation keeps (or drops) its take in history per
  dictation-keep-in-history. → **gap**
- **B23** Device picker lists devices, pre-warms on selection, and the
  test-connection button probes endpoint and model. → `unit:dictation`
  (transport/store/stage), `unit:Settings`
- **B24** The optional cleanup pass re-transcribes finished text through
  the cleanup endpoint/model before delivery. → **gap**
- **B25** Custom names and custom dictionary influence transcription and
  are per-entry editable. → **gap** (shipped without coverage)
- **B26** The dictation history panel lists takes, supports delete,
  clear, and re-transcribe; trays re-sync. → **gap**

## Hotkeys

- **B27** Open, prev, next, dictate, and resend hotkeys are individually
  bindable; a rebound hotkey takes effect live without restart, and the
  old binding stops firing. → **gap** (unit:hotkey_registry covers
  registration only)
- **B28** While the settings window has focus, global hotkeys suspend
  and resume on blur. → `unit:Settings` claim; e2e **gap**
- **B29** Chord recognition follows the platform key-stream facts in
  `docs/platform-behavior.md` (RECORD-less Linux limitations included) —
  a chord valid for the profile pastes on release. → `e2e:walk`
  (rides the stream)

## Windows & surfaces

- **B30** The menubar/tray item opens the menu on left-click and offers
  settings, resend, and quit on right-click on every platform. → **gap**
- **B31** Settings opens from the tray right-click and from the macOS
  dock icon. → **gap**
- **B32** A second launch does not start a second instance; the existing
  one surfaces. → `e2e:duplicateLaunch`
- **B33** The settings window remembers its size between opens and
  clamps a stored value below minimum. →
  `unit:lenient_window_size` (settings.rs), e2e **gap**
- **B34** The pill honors placement setting, and its visual contract
  (corner rounding, transparency) holds on every platform. → **gap**
  (pixel checks pass on unstyled windows)
- **B35** Autostart toggle registers/unregisters launch-on-login. →
  **gap** (`unit:settings` covers serialization only)
- **B36** Start-minimized launches to tray/dock with no visible window
  but full function. → **gap**

## Settings & app data

- **B37** Every setting change takes effect on live behavior (limit,
  modes, placement, exclusions, hotkeys) without restart. → **gap**;
  individual pieces under B04/B06/B18/B34/B27
- **B38** Settings persist correctly across restart, including hand-edit
  and downgrade tolerance. → `unit:storefile`, `unit:settings`

## Updates & lifecycle

- **B39** Updater feed is well-formed and matches the signed artifact. →
  `ci:verify-feed`
- **B40** Applying an update preserves user data (history, images,
  settings, dictation history). → **gap** (fresh-install leg covers
  first run only)
- **B41** Update-status events surface progress in settings. →
  `unit:updates` (thin), e2e **gap**

## The parity rule (applies to every behavior above)

- **B42** Every behavior in this manifest is asserted on Windows, macOS,
  and Linux desktop. A behavior with no leg on an OS is a failing entry
  in the coverage manifest, not an acceptable platform variance; real
  platform differences live in `docs/platform-behavior.md` and are
  expressed there, not in missing tests. → **gap** (manifest enforcement
  itself is unimplemented)
