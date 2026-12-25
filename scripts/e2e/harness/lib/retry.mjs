// retry.mjs — the two-level deadline: a tight per-poll window fails fast,
// the beat/unit is re-issued up to one extra attempt to absorb transient
// races (X selection hand-off, portal handshake, clipboard contention),
// and if the observable still never arrives the caller fails the scenario
// naming the beat. Success costs only real delivery time.
import { pollUntil } from './poll.mjs';

// stateFn may re-issue the action itself (a paste, a clipboard claim,
// an activation) so the retry re-drives the cause, not just the read.
export async function pollWithRetry(stateFn, { timeoutMs = 4000, intervalMs = 250, attempts = 2 } = {}) {
  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    if (await pollUntil(stateFn, { timeoutMs, intervalMs })) {
      return { ok: true, attempt };
    }
  }
  return { ok: false };
}

// paste/capture class: write side effects live in stateFn alongside the read
export const pastePoll = (stateFn, opts) => pollWithRetry(stateFn, { timeoutMs: 3000, ...opts });
