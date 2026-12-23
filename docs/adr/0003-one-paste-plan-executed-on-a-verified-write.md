# ADR 0003: One paste plan, executed only on a verified write

## Status

Accepted (2026-12-23)

## Context

The paste path was the last ordering-critical module with no tests: the
invariant (hide → clipboard write → platform inject → frontend emit →
promote-if-configured → search clear) lived procedurally in `run_paste` with
interleaved platform cfg-blocks, reachable only by running the app. Failure
behavior was accidental: log lines scattered per platform, plus a
linux-only status chip. The most damaging real failure (an image entry whose
PNG file is missing on disk) early-returned before self-paste marking and
then still injected Ctrl+V — the target app received stale clipboard
content, and the capture watcher could re-record foreign content.

## Decision

The paste module's interface is the paste plan: a pure core decides the
ordered steps and the verdict of each paste request (closed set: Pasted /
NoSelection / WriteFailed / MissingAsset / PasteBackUnavailable) before any
effect fires. The executor is the one adapter that turns a plan into real
effects, at the same seam keyrouter actions already cross. The macOS
focus-handoff decision (which pid becomes the paste address) is testable
logic over an injected front-process probe. Verdict discipline: injection
fires only on a verified clipboard write; any write failure aborts the
remaining plan; a non-Pasted verdict never promotes and always replaces the
scattered log/chip reporting with one user-visible consequence.

## Consequences

- The paste pipeline is unit-testable through the plan interface; ordering
  regressions become unrepresentable rather than guarded.
- The manual Ctrl+V fallback for rare clipboard-write errors is deliberately
  dropped: never fire Ctrl+V against unverified content.
- The stale-clipboard injection on a missing image asset disappears.
- A failed injection reads as PasteBackUnavailable and is shown, per
  platform, at the same place for all mechanisms.
