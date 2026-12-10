# ADR 0001: Every key crosses exactly one dispatcher

## Status

Accepted (2026-12-10)

## Context

Keys reaching clipboard logic had several dispatch owners: the global-shortcut
plugin handler and platform-conditional registration blocks in `lib.rs`, the
Wayland portal listener, and the Windows daemon/hook worker closing over the
key stream — plus a separate in-worker path for bezel keys. On Windows this
produced real double-dispatch bugs: while the bezel was visible, both the
daemon and the registered shortcut fired, so a chord release walked twice and
pasted twice. The rule that emerged ("daemon owns keys while the bezel is
visible; shortcuts own keys while it is closed") survived as cfg-block
guards and comments spread across the dispatch sites.

## Decision

All key events and role triggers pass through one key router. The router owns
chord-modifier tracking and the paste-arm; bezel visibility and search state
are adapter-supplied per-delivery facts so gating stays on the real window
state. The router absorbs bezel-key interpretation and is built as a pure
core that emits actions, with each platform source as a one-line adapter at
its seam. The paste-arm is disarmed at the paste seam on every trigger, so
each paste entry point inherits the exactly-one-paste rule. Exactly one
dispatcher exists; no platform keeps its own guard against the others.

## Consequences

- Double-dispatch bugs become unrepresentable rather than guarded against.
- The dispatch chain is unit-testable through the router interface (synthetic
  key sequences, no OS hooks).
- Platform differences live in adapters, not in parallel dispatch blocks.
- Adding a key or a role means touching the router and its adapters once.
- The Windows skip-while-visible rule is source-shaped: it is a policy on the
  shortcut source, not a per-role guard, so it lives on the router core as
  `ShortcutPolicy::SkipWhenVisible` rather than at any call site.
- Known race, accepted: the executor disarms at the paste seam after the core
  emitted RequestPaste, so a shortcut that re-arms the core in that window
  loses its arm. The core itself disarms when consuming an arm; the seam
  disarm exists to cover paste entry points that bypass the core. Both
  disarm paths together bound the lost-paste window to sub-milliseconds.
