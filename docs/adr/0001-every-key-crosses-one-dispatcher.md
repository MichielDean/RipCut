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
bezel-visible and paste-arm state, absorbs bezel-key interpretation, and is
built as a pure core that emits actions, with each platform source as a
one-line adapter at its seam. Exactly one dispatcher exists; no platform keeps
its own guard against the others.

## Consequences

- Double-dispatch bugs become unrepresentable rather than guarded against.
- The dispatch chain is unit-testable through the router interface (synthetic
  key sequences, no OS hooks).
- Platform differences live in adapters, not in parallel dispatch blocks.
- Adding a key or a role means touching the router and its adapters once.
