# e2e flake ledger

Every nondeterministic e2e failure class gets an entry here: the failing
shape, the root cause, the fix, and the run that proved it. A single green
run never closes an entry; the class closes when a consecutive streak of
release runs passes with the fix in place. When a new failure shape
appears, record it before diagnosing so the evidence survives the session.

## Gauge protocol (how evidence is measured)

Local stability evidence rides a bounded script: a full tauri build
(custom-protocol — a plain cargo build serves `Directory(../dist)` and
produces webview-less binaries), N consecutive full suites on distinct
display numbers, and a verdict that parses the result file: scenario
count ≥ 20, zero failing scenarios, and a loud failure on a missing
result payload. A green without a verified result payload is not
evidence.

## 1. Release-run version skew (closed)

- **Shape:** `ui-renders` / `pill-idle-receipt` / `panel-*` fail with
  `receipt app=X.Y.Z but the built package is X.Y.(Z-1)`; only
  release-shaped main pushes (feat/fix), never PRs.
- **Root cause (two layers):** release runs build the version-synced
  tagged tree while e2e checked out the trigger SHA (skew by one sync
  commit); and the tag hand-off silently evaluated empty because the
  reusable-workflow call inputs resolve `needs.<dep>.outputs` only when
  the dep is in the caller's `needs` array.
- **Fix:** pipeline passes the tag into `e2e.yml`; e2e callers pin the
  checkout to `inputs.tag` and list `version` in their needs (#264, #269).
- **Proven:** run 53013944681 — all three e2e legs read the tagged tree
  (receipt versions match the checkout); draft v1.25.3 staged.

## 2. Dictation clipboard restore vs paste target (closed)

- **Shape:** `dictation-deliver` fails as "the transcript never reached
  the mirror target"; the target buffer holds the pre-dictation sentinel.
- **Root cause:** the delivery's clipboard restore (which exists to hand
  the clipboard back after the paste) is the only diff the target's
  arm-and-diff paste resolution ever sees — it pasted the restore's echo
  and never the transcript. On windows, first-round restore writes also
  contended with live pasteboard reads.
- **Fix:** the app waits for read evidence before restoring (windows polls
  `GetOpenClipboardWindow`; others a calibrated settle, #263/#268); the
  mirror target tracks a pre-window baseline and pastes content that
  landed by arm time (#263 follow-up, #270 deadline branch).
- **Proven:** consecutive dictation+panel chains green locally and in
  CI (runs on the 1.25.x/1.26.x lines).

## 3. Panel webview keyboard focus (linux CI) (closed, watch)

- **Shape:** panel legs fail with the window activated and verified as
  `getactivewindow` while every XTEST press produces no gesture receipt;
  green runs accept the first press.
- **Root cause:** top-level WM focus took, the WebKitGTK widget inside
  never (re)grabbed the keyboard after the window swap; the keys die
  between window and document.
- **Fix (#279):** after a dead press, retries also `windowfocus` + click
  the panel body's empty lower margin (inert to rows: they sit at the
  top); a final dead press logs the open/visible window dump so any
  recurrence arrives with evidence.
- **Proven:** linux/windows e2e green with the kick live (run
  53040108029); local runs green with the kick forced on every attempt.
  **Stability gauge 2026-12-31:** honest 3-consecutive-run local sweep
  (43/43 scenarios each, run-checked result files, non-vacuous greens)
  on main's v1.27.2 tree — panel legs green every run. The gauge script
  itself initially produced three vacuous greens (missing binary, empty
  result file counted as zero fails) — the lesson stands: a green
  without a verified result payload is not evidence.
- **Empirical retirement:** the panel legs went green in four
  consecutive release-shaped main runs after #279/#281 merged
  (53040108029→, 53047756374, 53048076863, 53048081321 — the last four
  e2e/linux+windows passes; drafts v1.27.3–v1.27.6 staged). Class
  closed 2026-12-31.

## 4. Fixture-text match ambiguity (any CI) (closed, watch)

- **Shape:** `search-paste` fails "no unambiguous \"ab\"-seeded item in
  the store" immediately after legs that read or paste the very same
  item.
- **Root cause:** the seeded text embeds a random hex uid; when the uid
  itself carries `ab` (dice roll ~3% per seeded run), the single-match
  contract the search scenario asserts breaks — the fixture text is
  ambiguous by construction.
- **Fix (#281):** the scenario uid charset excludes `a`/`b`; uniqueness
  unchanged, single-match always holds.
- **Proven:** 200k-sample uid check + lint/tests; awaiting the
  consecutive-green confirmation in CI. The local stability gauge (3×
  full linux suite on the v1.27.2 tree, pre-#281) passed all runs, so
  the ~3%/run dice roll simply didn't trip — which is exactly why the
  fixture contract is now deterministic instead of probable.

## 5. Merge bypass vs required e2e checks (process)

- **Shape:** failing e2e never actually blocked main, because merges
  (owner or agent admin merges) skip the ruleset's required checks.
- **Rule:** force-merge only after the failing leg is diagnosed with
  evidence and the fix is understood; otherwise PR + auto-merge and let
  the checks decide. This ledger entry exists so every future bypass is a
  documented exception, not a habit.

## Watching list (no failure known yet, inherent risk)

- `pillClick`'s 150ms "one tick for the pill to flip interactive" is
  pacing, not synchronization; the click-stop leg loops clicks, so a slow
  interactive flip costs clicks, not verdicts — revisit if pill click
  legs grow fixed waits.
- App restarts race the singleton port (`SIGKILL released it` notices in
  logs); `killApp` already polls the port free — keep any new restart
  path on the same primitive.
- Store-history cap (5) vs seeded counts: any leg that captures more than
  it expects evicts upstream fixtures. Every cap-bumping leg must count
  its captures; new scenarios inherit `writeSettings` limits.
