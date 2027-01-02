# Full-chain e2e suite (`scripts/e2e/`)

Each driver runs the **real chain** on a real session for one OS: real
system clipboard, real injected keystrokes, a real foreground paste
target, and assertions read from exactly what the running app persists to
disk (`stores.json` — the persisted history you can find in the app data
directory; read as-is, not through any app API). There is no in-process
control channel and no app instrumentation: the only app flags used are
the existing `--trusted` (macOS) and none others.

Scenarios run in a fixed order (same on every OS):

| # | scenario | assertion source |
|---|---|---|
| 1 | capture-text (system copy → app history) | `stores.json` front item |
| 2 | bezel-open (hotkey opens the overlay) + release-paste (chord release pastes) | frontmost/visible-window probe + screenshot + foreground readback |
| 3 | walk-prev-paste (step back, paste item 2) | foreground readback |
| 4 | search-paste (Tab, type, Enter pastes the match) | foreground readback |
| 5 | paste-back-roundtrip | system clipboard + foreground readback |
| 6 | dedupe-cap (cap at limit; re-copy moves, never duplicates) | `stores.json` |
| 7 | self-paste-guard (app paste is not re-captured) | clipboard + readback + unchanged `stores.json` ordering |
| 8 | image-capture (PNG in clipboard → persisted) | `stores.json` image entry + `images/<hash>.png` |
| 9 | ui-renders (bezel actually rendered the store view) | `ripcut-debug.log` render receipt (`view rendered: … counter=N/M`, logged by the frontend for every rendered view; a missing line means the store state never crossed the IPC boundary — the empty-history class no disk assertion can catch). The receipt's `app=<version>` must match the built package: a stale cached frontend logs an old version. |
| 10 | cancel-paste (bound cancel key during the chord) | mirror readback stays empty after the chord release while the bezel was open — the Esc/paste "cancel" regression is caught at the gesture, not in a unit test |
| 11 | duplicate-launch (singleton guard) | a second app instance exits within the guard window and logs `singleton: duplicate launch exits`; the first instance keeps clipboard duty |
| 12 | no-stray-console (Windows) | no visible console window exists while the app and its helpers run — the hook-daemon/taskkill spawn regression that flashed a command window beside the app |

Dictation-pill beats (`scripts/e2e/pill-beats.mjs`) run after the paste
chain on windows and linux, served by the harness's own dictation server
stub (`harness/lib/dictation-server.mjs`: `/health` plus one
deterministic transcript — `RIPCUT_DICTATION_ENDPOINT` rides the app
spawn env, so no real server is needed). Click/drag legs branch on the
take's own state: a live recording take asserts the cancelled/stopping
receipts, a mic-less host's error pill self-dismisses too fast to click,
so those legs skip honestly there (the capture-capable Mokey run
verified them live 9/9 — see #197 comment 8061988029):

| pill beat | assertion source |
|---|---|
| pill-idle-receipt | `pill rendered: stage=idle app=<version>` at webview load |
| pill-window-show / pill-recording | the pill window's real map state + `stage=recording` receipt while the dictate chord is held (or the honest error state on mic-less hosts) |
| pill-levels | `dictation level: sample=N level=…` lines (~1/s logged from the real capture callback) |
| pill-flip-latency | the `dictation stage: stopping` emit vs the `stage=stopping` receipt, both ms-stamped in one log (budget 50 ms) |
| pill-dismiss | the pill window unmapped on the stage timer |
| pill-cancel-x | `stage=cancelled` receipt through `dictate_cancel` |
| pill-click-stop | `stage=stopping` receipt through `dictate_pill_stop` (the hotkey's release path) |
| pill-drag | the pill window's rect moves for the take; no geometry file is written |

Dictation dev-wav beats (`scripts/e2e/dictation-beats.mjs`) run right
after the pill beats on all three OSes — they replace the two dedicated
`dictation-e2e-<os>` drivers (one harness, no drift; #216). The app's
own dev trigger (`--dictate-dev <wav> --dictate-delay <ms>`, no mic
needed) rides one take through the real chain: transport upload →
last-dictation slot → dictation paste plan (concealed clipboard write)
→ paste into the focused mirror target, with the harness stub server
answering the deterministic transcript:

| dev-wav beat | assertion source |
|---|---|
| dictate-hotkey-register | the `global shortcuts registered` line names the registered dictate chord |
| dictation-deliver | the transcript lands in the focused mirror target within the delay window |
| dictation-slot | `dictations.json` head = the delivered transcript (id + created_ms present) |
| dictation-context | the dev-wav upload's multipart `context` field and the head's chain receipt `ctx=<app|none>` agree (slice #230; app-only per platform decision #190 — mac/title/selection and selection are structurally None today) |
| dictation-audio-persisted | the head's own WAV: `dictations.json.audio/<head.audio>` exists, RIFF receipt (slice #199) |
| dictation-conceal | the app's write receipt names the concealed shape (windows history-exclusion formats; mac `org.nspasteboard.ConcealedType`; linux carries no pasteboard privacy formats and the receipt names the plain write). The live pasteboard marker read stays informational — the restore step returns the pasteboard to the pre-dictation content shortly after delivery, so a live read races the restore |
| dictation-clipboard-restored | the pre-dictation clipboard sentinel (seeded before the take) is back on the system clipboard after delivery — a manual Ctrl+V pastes the previous clip, not the transcript |
| dictation-suppressed | `stores.json` history holds 0 copies of the take (the capture poller skips a marker-carrying write) |
| dictate-esc-cancel / dictate-silent-hold | the registered chord drives a live take: `dictation take cancelled (discard gesture)` / `dictation take discarded` receipts, nothing pasted — mic-dependent legs that skip honestly on mic-less hosts (the pill pattern; live-chord runs on capture-capable hosts) |
| dictation-settings-endpoint | the settings-sourced dictation endpoint beats the env override: a second stub server's transcript, written into `settings.json` as `dictation_endpoint`, is what the dev take delivers (slice #201) |
| dictation-sub-second-stored | a 0.4 s dev wav transcribes, delivers, and persists: the store keeps every take, however short (storage is unconditional) |
| dictation-store-restored | a full-length take re-persists after the refusal leg (the resend beat reads a real head) |
| dictation-resend | the bound resend chord (`hotkey_resend`) re-pastes the persisted slot head into the focused mirror target with zero capture (`dictation resend dispatched` receipt; mac skips honestly — runner synthetic keys never reach the OS hotkey registration) |
| dictation-auto-stop | the 5-minute watchdog + token-atomic stop, recorded live on #196 (a real 5-minute hold is out of run budget per leg) |

Dictation-panel beats (`scripts/e2e/panel-beats.mjs`) run right after the
dictation beats on every OS whose adapter exposes the panel primitives
(linux; adapters without them skip honestly). The panel is tray-opened
and no runner can reach a tray menu, so the beats ride `--panel-open` —
the tray item's own show path (`panel::show`), fired at startup.
Actions are driven on the panel's keyboard routes (the same handlers the
buttons fire), so no beat depends on click geometry:

| panel beat | assertion source |
|---|---|
| panel-open | the panel window's real map state + the `panel rendered: entries=N groups=M discarded=hidden app=<version>` receipt (one seeded take, through the app's dev trigger) |
| panel-delete | the Delete key routes the delete handler: `panel mutation: delete … remaining=…` receipt + a drained `dictations.json` + `tray resend entry: drained` (the store-drain tray sync) |
| panel-re-transcribe | the saved wav re-runs the transport (`panel re-transcribe: entry=… ok` receipt); the store head rewords to the stub's transcript with id/created_ms carried |
| panel-re-transcribe-expired | the audio file deleted out from under the live entry: the `panel re-transcribe: entry=… failed: …audio file is gone` receipt, the entry's text unchanged (toctou, visible failure, no retry) |
| panel-clear-all | the two-gesture clear (`a` again executes): `panel mutation: clear …` receipt, empty entries array, audio dir empty |
| panel-show-discarded | a seeded discarded entry (note carries the reason) hidden behind the toggle: the `s` key flips the render receipt to `discarded=shown` with both entries counted |

CI runs one driver per runner (`pipeline.yml` job `e2e`, matrix
ubuntu/windows/macos; windows and linux each run their complete chain,
macos the core gate by default) — all three now run the shared node
harness (`scripts/e2e/harness/run.mjs <os>`) with the compiled
mirror-target binary from the build artifact — uploads `e2e-<os>` with
`e2e-result.json` plus screenshots, and the `report` job renders a
per-scenario table in the run summary.

## The behavior-manifest gate (`harness/check-manifest.mjs`)

`docs/behaviors.md` lists every user-visible behavior (B01–B42) with its
coverage citation: `e2e:<leg>`, `unit:<module>`, `ci:<workflow>`, or `—`.
The manifest check enforces that contract both locally (the pre-commit
hook runs it whenever `docs/behaviors.md`, the baseline, or any harness
`.mjs` changes) and in CI (the `test / frontend tests` job):

- every `e2e:<leg>` citation names a leg that exists in
  `scripts/e2e/scenarios.mjs` or a `*-beats.mjs` driver;
- every `unit:<module>` citation names a Rust or TS module that actually
  contains tests (`#[test]` files / test modules on the Rust side,
  `*.test.ts(x)` on the TS side);
- every `ci:<workflow>` citation names a workflow file;
- B42 parity: the check scans the per-OS flow modules
  (`harness/os/linux-scenarios.mjs`, `harness/os/windows-scenarios.mjs`,
  the `runMac` body in `scenarios.mjs`) for a leg inventory per OS and
  reports every cited leg missing on some OS.

### Baseline policy

Uncovered behaviors (`—`) fail the check unless they are listed in
`harness/manifest-baseline.json` — the pinned set of gaps the
test-coverage plan closes in later PRs. Everything else is immediate:

- a behavior regressing to uncovered while absent from the baseline → fail;
- a baseline entry whose behavior gained coverage (stale entry) → fail —
  coverage lands by deleting the entry from the baseline, which the diff
  then shows for review;
- a baseline entry naming no behavior in the manifest → fail.

The gate's strictness lives in one place: the `CONFIG` block at the top
of `check-manifest.mjs` (`coverage: 'baseline' | 'fail'`,
`parity: 'warn' | 'fail'`). As gaps close, delete baseline entries; once
the baseline is empty, set `coverage: 'fail'` and delete the file —
every warning the gate emits today becomes a failure. Regenerate the
baseline from a clean tree with `node scripts/e2e/harness/check-manifest.mjs --write-baseline`.

### Desktop parity in the regular gate (no nightly)

`e2e-nightly.yml` is gone. Its two jobs now run inside the reused
`e2e.yml` on the regular PR/main matrix via the `parity` input set by
`pipeline.yml`: `linux gnome parity` runs the full chain under
gnome-shell (the DE layer the openbox runs never start), and
`windows installer smoke` runs the real NSIS installer — silent install,
launch assertions, update-mode reinstall with the desktop-shortcut count
asserted unchanged. The installer smoke runs only when the build stage
produced the NSIS bundle (main pushes; PR runs build no bundles), while
the gnome parity job gates on every linux e2e run.

## Running locally (Linux)

### The Wayland fallback rig (`linux-wayland`, issue #202)

`node scripts/e2e/harness/run.mjs linux-wayland` runs the dictation
fallback on a real Wayland session the rig owns: a headless sway
(`WLR_BACKENDS=headless`, pixman renderer, no compositor of its own on
the runner) replaces the Xvfb world, and the app runs pure-Wayland —
where global hotkeys cannot exist and the honest surface is the portal
attempt, the tray "Dictate" toggle, and the on-pill stop.

| scenario | assertion source |
|---|---|
| wayland-capture-seed | the wayland clipboard (`wl-copy`, `text/plain;charset=utf-8`) reaches the history store through the capture poller |
| wayland-session-detect | the app's own receipts: `wayland session: skipping X11 hotkey registration`, the portal delegate line, the portal refusal, `wayland: global shortcuts unavailable`, and the `platform: wayland-portal-fallback · dictation: tray/pill button · paste <mech>` status receipt |
| wayland-wtype-input | real keystrokes land in the focused mirror-target through wtype (the delivery mechanism's own fact; the paste target claims the seat via typed-probe growth + sway IPC focus) |
| wayland-toggle-start / wayland-toggle-stop / wayland-pill-render | `--dictate-toggle-at` drives the tray toggle's exact dispatch (`perform_dictate_toggle`): start stage receipt, the pill's render receipt, and the same-button stop's `stopping` (or the honest no-take receipt) |
| wayland-dictation-deliver / wayland-dictation-slot | the dev-wav chain under sway: upload → slot → concealed write → wtype paste into the focused target; `dictations.json` head = the delivered take |
| wayland-history-clean | the capture poller skipped the dictation write |
| wayland-status-mechanism | the status receipt names the wtype mechanism beside the fallback state (a ydotoold-less rig cannot claim uinput paste) |

Two rig facts worth knowing before debugging a run:

- Some runners' environment shuts the headless sway down (graceful
  "Shutting down sway" in its log, ~200 ms after a webkit app maps its
  windows; the signaler is not provable from the sandbox). The adapter
  keeps a live compositor: a keeper revives sway in the same runtime dir
  (the socket name never changes), app beats retry once on live sway,
  and the paste target is re-spawned per beat so its connection is
  always the live compositor's.
- ydotoold is deliberately unaddressable (`YDOTOOL_SOCKET` points
  nowhere): the app's paste demonstrably rides wtype, and uinput events
  cannot land in any other session's compositor.

### Running (Linux, X11)

```sh
npm ci && npm run build
cd src-tauri && cargo build --locked
cd mirror-target && cargo build --release && cd ..
cp mirror-target/target/release/mirror-target src-tauri/target/release/
E2E_DISPLAY=:70 node scripts/e2e/harness/run.mjs linux   # outputs to ./e2e-out
```

Needs: xvfb, openbox, xdotool, xclip, imagemagick, dbus-run-session
(dbus-x11) and node. The harness creates its own Xvfb display
(overridable with `E2E_DISPLAY`, and it refuses a display already owned
by another session) and sandboxes all app data under
`e2e-out/work/xdg` via `XDG_DATA_HOME` / `XDG_CONFIG_HOME`, so a dev
machine's real RipCut data is never touched.

Verified locally 2026-12-10: all scenarios pass end to end on this
recipe (see the run summary for the CI-confirmed status per OS).

## macOS notes

- TCC is provisioned with `sudo sqlite3` inserts before launch
  (Accessibility for the binary and `osascript`, AppleEvents for
  System Events and TextEdit, ScreenCapture for `screencapture`). This
  relies on runners shipping with SIP disabled — on a personal Mac with
  SIP enabled the inserts will not stick; grant permissions via System
  Settings and run the script manually instead.
- The macOS pasteboard privacy gate ("Paste from Other Apps",
  macOS 15.4+) is handled best-effort with an insert of
  `kTCCServicePasteboard` into the user TCC db. If the capture-text
  scenario fails with the gate mentioned, the service name has changed
  on that runner image — check the app log (`ripcut-debug.log`,
  "pasteboard access granted") and adjust the service name.
- `--trusted` is verified right after provisioning; the suite aborts
  with a clear lowercase message if trust did not take, instead of
  letting keyboard events vanish silently.
- The paste target is the compiled mirror-target binary's focused text
  window; the paste readback is its disk mirror, never an app API.

## Windows notes

- Modifier holds are exact: a raw `SendInput` P/Invoke helper keys
  Ctrl/Shift down, taps V (and Left / Tab inside the hold), then
  releases. Releasing Ctrl (with the hotkey carrying Ctrl) is what
  triggers the paste — that is the app's real release-to-paste flow.
- The bezel never takes focus on Windows; the daemon LL-hook stream owns
  bezel keys, and the app captures the foreground (the mirror target)
  when the bezel opens and restores it for the paste.
- One known side effect: keystrokes sent during the hold also land in
  the focused mirror window (scratch content). Readbacks therefore use
  select-all+copy of the mirror's full buffer and assert with exact
  equality or `EndsWith`, and use one scratch target only.
- The image scenario uses `Clipboard.SetImage` (STA); the app persists
  the captured PNG under `images/`.

## Linux notes (X11)

- Windows parity on X11: the RECORD key stream owns every key and the bezel
  takes no focus (like Windows). The driver holds Ctrl+Shift through open +
  walk and the chord release (Ctrl up first) IS the paste — the app's real
  release-to-paste flow. Search/digit taps chord-held cross the same stream.
- The mirror target acts as the paste target (F2 clears its buffer;
  select-all and copy go through its own bindings). Keystrokes sent
  during the hold also land in the focused mirror window (scratch) —
  readbacks assert ends-with, as on Windows.
- If the X server lacks the RECORD extension, the app degrades to a
  QueryKeymap modifier watcher (release-to-paste only) and the focused-bezel
  webview model returns; the e2e suite needs a RECORD-capable server.
- The app runs under `dbus-run-session` so the tray/StatusNotifier path
  gets a session bus even on a bare Xvfb.

## macOS paste target

The paste target is `mirror-target`, one compiled Rust binary
(`mirror-target/` crate) shared by all three OS adapters and carried in
the e2e build artifact — never in a release installer. The buffer mirror
to `E2E_TARGET_OUT` on every change plus a 300ms tick is the shared
contract; the mac run keeps the frontmost keeper
(`E2E_TARGET_FRONTMOST=keep`). It replaced Tk (mac) because Tk's cold
start on runner images blocked inside `tk.Tk()` for the whole 240s
buffer-wait — the mac e2e's entire overhead; the compiled target
cold-starts in about a second.

## Troubleshooting

- App never ready: `e2e-out/work/app-stdout.log`, plus
  `app.ripcut.desktop/ripcut-debug.log` (and `ripcut-tap.log` on macOS) in
  the sandboxed data dir.
- Bezel never opens: confirm the hotkey registered in
  `app-stdout.log` ("global shortcuts registered"), and on macOS that
  the process is Accessibility-trusted (`ripcut --trusted`).
- Paste lands in the wrong window: the paste is delivered to the focused
  window after the bezel hides; on Linux the WM (openbox) refocuses the
  last active window — keep only the paste target alive besides the app.
- Every scenario "stuck": look at the screenshots in `e2e-out/`. The
  manifest `detail` fields quote exact expected vs found values.

## Injection exceptions (per-OS)

- Linux/macOS/Windows: all chords are injected OS-natively (xdotool,
  osascript System Events, SendInput). No OS needed a synthetic-input
  workaround.
- macOS only: a single Left tap may step **twice** (Tap + focused webview
  dispatch the same event on older flows; see walk scenario) — the walk
  assertion accepts items[1..2] and the detail field records the actual
  step result.

## Coverage

Single tier: every OS runs the complete chain — no core/full split. On
macOS the chord opens/closes via the registered hotkey (cgevent CGEvents)
while the bezel's walk/step, search-toggle and query keystrokes ride the
app's own `e2e-bezel-key` file sentinel (the identical `bezel_key` router
core, receipt-verified in the app log) — System Events delivers those keys
seconds late or never on CI runners, so the scenarios verify app-side state
instead of trusting injection. The CI gate's scenarios are identical across
all three OSes.
## macOS platform fact (proven, December 2026)

CGEventTaps at every location (HID included) receive no synthetic events
on current virtualized macOS runner images — measured across six
instrumented e2e runs with per-event tap logging. Real hardware events do
reach taps (that is how clipboard managers paste in production), which is why
release-to-paste on mac is a hardware-only behavior here:
release-to-paste coverage lives in the router core's state-machine tests
(`src-tauri/src/keyrouter.rs`: ctrl-up → RequestPaste), and the mac
paste-back itself is verified end to end via the accessibility channel
(System Events keystroke into the focused process) when dispatched in
full mode.
