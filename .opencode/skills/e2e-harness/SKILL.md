---
name: e2e-harness
description: Author, modify, or debug the e2e harness in scripts/e2e (adapters, scenarios, mirror-target, beat servers). Run the harness gates before committing; keep the single-tier and polling-discipline contracts. Triggers on any change to scripts/e2e/** or mirror-target/**.
---

# e2e Harness

## Gates (mandatory, before every commit touching scripts/e2e/** or mirror-target/**)

```sh
npx --no-install eslint --max-warnings 0 scripts/e2e
node scripts/e2e/harness/check-links.mjs
cd mirror-target
cargo check --target x86_64-pc-windows-msvc
cargo check --target x86_64-apple-darwin
cargo check --target x86_64-unknown-linux-gnu
```

All must exit clean. The wiring check catches adapter↔scenario contract
breaks; eslint's no-undef catches never-imported calls; the per-target
cargo checks compile every cfg'd branch before push (a runner slot is
40 minutes and should never be used to discover a type error). Run them
the same moment any cross-file change lands — not after a push.

## Contracts

- Every adapter (`harness/os/<os>.mjs`): `export async function run(ctx)`,
  binds `ctx.os = api` before calling its flow entrypoint, and
  late-binds `ctx.os.store = ctx.store` (the api object snapshots the
  store at module load; an unbound ctx runs scenarios against the
  OS-name string or an undefined store).
- Single tier: every OS runs the complete chain. No core/full splits.
- Flow modules destructure only names the adapter's api surface declares.
- Per-OS injection channels: mac System Events for bezel keys (runner
  CGEventTaps see no synthetic events), chord open/close via cgevent;
  linux xdotool; windows SendInput chords through the persistent
  winbeat.ps1 server.

## Investigate the verdict before the injection (proof-first debugging)

A scenario that fails while later identical chords clearly deliver means
the verdict surface is suspect before the injection is. Read the failure's
screenshot or the app's own debug log and check what the verdict actually
saw (that is why failure details name the observable, e.g.
`bezel-open` lists the ripcut window titles it polled). Worked case:
macOS `bezel-open` failed five chord re-issues, yet `ripcut-debug.log`
showed chords delivered and the run screenshot showed a bezel — the
window title was `"Tauri App"` because `tauri.macos.conf.json`'s
`app.windows` array replaced the whole base entry (Tauri platform config
merges overwrite whole keys and swap arrays wholesale, never field-merge).
Rule for product config: a `tauri.<os>.conf.json` windows entry restates
every base field it depends on — title, size, decorations, alwaysOnTop —
because one-field overrides silently fall back to Tauri defaults for the
rest. Diff the real window shape (AXTitle/size over System Events) when
any window-existence verdict never once flips true.

## Polling discipline

Every pass/fail decision is a bounded reactive poll on externally
observable state (store front, target mirror, pasteboard, receipts).
Never a sleep as a settle; never a single read as a verdict. Sleeps only
as keystroke-protocol pacing inside a beat. Absence waits (a re-capture
that must not happen, a paste that must not land) are bounded watches
whose flip decides the assert.
