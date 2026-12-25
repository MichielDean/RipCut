// poll.mjs — reactive polling for the e2e harness: poll a predicate until
// it holds or the deadline passes (no settle sleeps; timeouts bound the
// wait, the readback decides the verdict).

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function pollUntil(fn, { timeoutMs = 10_000, intervalMs = 200 } = {}) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await fn()) {
      return true;
    }
    await sleep(intervalMs);
  }
  return false;
}
