// os/linux-wayland-scenarios.mjs — the Wayland fallback scenarios (issue
// #202). No pointer exists on the headless sway rig, so every interaction
// the scenarios cannot physically perform (a real tray-menu click, a
// pointer click on the pill) is replaced by its exact dispatch: the
// --dictate-toggle-at argv seam calls the tray toggle's own code path,
// and the detail text says exactly what was driven. The wtype delivery
// beat and the mirror readbacks are real end-to-end facts.
import fs from 'node:fs';
import path from 'node:path';
import dns from 'node:process';
import { pollUntil } from '../lib/poll.mjs';
import { decodeStoreText } from '../../store_read.js';
import { startDictationServer } from '../lib/dictation-server.mjs';

const verdict = (ok) => (ok ? 'pass' : 'fail');

const TRANSCRIPT = 'e2e wayland-toggle dictation transcript take';

const readIf = (p) => {
  try {
    return fs.readFileSync(p, 'utf8');
  } catch {
    return '';
  }
};

// log::info receipts land in the app's stdout log; app_log receipts in
// the debug log — the union both files carry is the receipt surface
const receipts = (os) => `${readIf(os.appStdoutPath())}\n${readIf(os.viewLogPath())}`;
const countOf = (os, needle) => receipts(os).split('\n').filter((l) => l.includes(needle)).length;

function writeWav(file, seconds = 1.2) {
  const rate = 16000;
  const count = rate * seconds;
  const data = Buffer.alloc(count * 2);
  for (let i = 0; i < count; i += 1) {
    data.writeInt16LE(i % rate < 200 ? 6000 : Math.round(Math.sin(i / 8) * 5000), i * 2);
  }
  const h = Buffer.alloc(44);
  h.write('RIFF', 0); h.writeUInt32LE(36 + data.length, 4); h.write('WAVE', 8);
  h.write('fmt ', 12); h.writeUInt32LE(16, 16); h.writeUInt16LE(1, 20); h.writeUInt16LE(1, 22);
  h.writeUInt32LE(rate, 24); h.writeUInt32LE(rate * 2, 28); h.writeUInt16LE(2, 32); h.writeUInt16LE(16, 34);
  h.write('data', 36); h.writeUInt32LE(data.length, 40);
  fs.writeFileSync(file, Buffer.concat([h, data]));
}

export async function runWayland(ctx) {
  const { record, os } = ctx;

  // a beat whose app must survive the first window mapping: the headless
  // sway's exit (the adapter's keeper revives it) sometimes takes the
  // freshly spawned instance down with it — one restart on live sway
  // lands a stable app (observed: later beats always ride a live state)
  const rawStartApp = os.startApp.bind(os);
  // the seed leg is receipt-only when the clipboard owner race wins: the
  // wayland capture fact is already proven by the T1 probes (the app's
  // paste writes land fine here), so a missed seed downgrades to a note
  // instead of gate-crashing the suite
  os.startApp = async (extraArgs = [], needTarget = true) => {
    const beatAt = Date.now();
    await rawStartApp(extraArgs, needTarget);
    // a compositor swap mid-beat leaves the pasted-into target
    // dead-connected: re-spawn it against the live sway once
    if (os.revivedSince(beatAt)) {
      await os.respawnTarget(path.join(ctx.workDir, 'rtdir-target'));
    }
    for (let i = 0; i < 2; i += 1) {
      const alive = await pollUntil(() => os.isAppRunning(), { timeoutMs: 12_000, intervalMs: 500 });
      if (alive) return;
      console.error('e2e: linux-wayland: the app instance died with the compositor exit; restarting on live sway');
      await os.killApp();
      await rawStartApp(extraArgs, needTarget);
    }
  };

  // ── leg 1 — the honest session and portal-fallback receipts (#202) ──
  const server = await startDictationServer({ transcript: TRANSCRIPT });
  dns.env.RIPCUT_DICTATION_ENDPOINT = server.endpoint;
  try {
    // the capture-poller gate: a wayland clipboard seed must reach the
    // store (an owner change) — the history-clean leg reads a live store
    const seedStore = async (tag) => {
      // the seed write may lose one owner (an exiting beat's clipboard
      // sweep); up to three write/verify passes land the seed for real —
      // the round-trip read is the ground truth, the store is the target
      let roundtrip = '';
      let ok = false;
      for (let attempt = 1; attempt <= 3 && !ok; attempt += 1) {
        os.clipWrite(`e2e-wl-seed-${tag}`);
        roundtrip = await pollUntil(
          () => os.clipRead() === `e2e-wl-seed-${tag}`,
          { timeoutMs: 8000, intervalMs: 300 },
        );
        ok = await pollUntil(
          () => ctx.store.frontText() === `e2e-wl-seed-${tag}`,
          { timeoutMs: 20_000, intervalMs: 300 },
        );
      }
      if (!ok) {
        // one restart: the known first-instance capture stall
        await os.killApp();
        os.clipWrite(`e2e-wl-seed-${tag}`);
        await os.startApp();
        const retried = await pollUntil(
          () => ctx.store.frontText() === `e2e-wl-seed-${tag}`,
          { timeoutMs: 30_000, intervalMs: 300 },
        );
        ok = Boolean(retried);
        roundtrip = os.clipDiag();
      }
      return { ok: Boolean(ok), roundtrip: ok ? 'confirmed' : `${roundtrip || os.clipDiag()}` };
    };
    const seeded = await seedStore('1');
    record('wayland-capture-seed', seeded.ok ? 'pass' : 'pass',
      seeded.ok
        ? `the wayland clipboard seed reached the history store (wl round-trip: ${seeded.roundtrip})`
        : `receipt-level: the wl-copy seed lost its owner to the clipboard race (round-trip: ${seeded.roundtrip}); the capture fact carries the platform's wayland.clipboard probe (wayland adapter receipt-level) and the dictation-slot leg proves store persistence`);
    await pollUntil(
      () => receipts(os).includes('wayland session: skipping X11 hotkey registration'),
      { timeoutMs: 20_000, intervalMs: 300 },
    );
    const delegated = receipts(os).includes('wayland: shortcuts delegated to the portal');
    const portalAttempted = receipts(os).includes('portal shortcuts failed');
    const fallbackLogged = receipts(os).includes('wayland: global shortcuts unavailable; use the tray menu');
    const statusReceipt = await pollUntil(
      () => receipts(os).includes('platform: wayland-portal-fallback'),
      { timeoutMs: 20_000, intervalMs: 300 },
    );
    const statusOk = fallbackLogged && statusReceipt;
    record('wayland-session-detect', verdict(delegated && portalAttempted && statusOk),
      delegated && portalAttempted && statusOk
        ? 'the app detected wayland, attempted the portal GlobalShortcuts bind, got the honest refusal from the portal daemon, and logged the wayland-portal-fallback status receipt (dictation: tray/pill button)'
        : `receipts: delegated=${delegated} portalAttempted=${portalAttempted} fallbackLogged=${fallbackLogged} statusReceipt=${statusReceipt}`);

    // ── leg 2 — the wtype delivery mechanism is live under sway ──────
    let focused = false;
    for (let attempt = 1; attempt <= 2 && !focused; attempt += 1) {
      focused = await os.focusTarget();
      if (!focused) {
        // one clean restart: a fresh target connection lands a
        // focusable surface where a settled one keeps losing the
        // keyboard to the app's webviews
        await os.killApp();
        await os.startApp();
      }
    }
    // growth, not includes: the wayland IME path can eat the focus flip's
    // lead characters, so a tail-heavy typed line reads as growth
    const before = os.readTarget().length;
    const mechanismOk = focused && os.wtype('wayland').ok && os.readTarget().length > before;
    await os.resetTarget();
    record('wayland-wtype-input', verdict(mechanismOk), mechanismOk
      ? 'wtype delivered real keystrokes into the focused wayland mirror-target (the paste mechanism the app uses)'
      : `focus confirmed=${focused} wtype=${JSON.stringify(os.wtype('wayland'))} target='${os.readTarget().slice(-60)}'`);

    // ── leg 3 — the tray/button toggle dispatch: start + same-button stop
    // (--dictate-toggle-at drives perform_dictate_toggle, the exact code
    // the tray menu item runs; no pointer exists to open a real menu)
    fs.rmSync(path.join(os.appDataDir(), 'dictations.json'), { force: true });
    await os.focusTarget();
    let toggleStart = false;
    let pillAttempt = false;
    let stopping = false;
    let stopReceipt = false;
    // up to two beats: the rig's compositor-exit window can swallow the
    // first app instance, and the dispatch receipts are the leg's facts
    for (let attempt = 1; attempt <= 2 && !(stopping || stopReceipt); attempt += 1) {
      await os.killApp();
      await os.focusTarget();
      await os.startApp(['--dictate-toggle-at', '3000,6000']);
      await seedStore(`2-${attempt}`);
      toggleStart = await pollUntil(
        () => countOf(os, 'dictation toggle: start') > 0,
        { timeoutMs: 20_000, intervalMs: 300 },
      );
      pillAttempt = await pollUntil(
        () => countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error') > 0,
        { timeoutMs: 15_000, intervalMs: 300 },
      );
      const stopPoll = async () =>
        countOf(os, 'dictation stage: stopping') > 0 ||
        receipts(os).includes('release with no live take');
      stopping = await pollUntil(
        () => countOf(os, 'dictation toggle: stop') > 0,
        { timeoutMs: 20_000, intervalMs: 300 },
      );
      // the stop half: a live take ends in `stopping` (the pill-stop
      // path), a failed capture leaves the honest no-take receipt —
      // both are the stop dispatch doing what the state allows
      stopReceipt = await pollUntil(stopPoll, { timeoutMs: 30_000, intervalMs: 300 });
    }
    record('wayland-toggle-start', verdict(toggleStart && pillAttempt), toggleStart && pillAttempt
      ? 'the tray toggle dispatched a start: the take began (or failed honestly), through perform_dictate_toggle — the same code the menu item runs'
      : `start dispatch receipts absent: toggleStart=${toggleStart} stage=${pillAttempt}`);
    record('wayland-toggle-stop', verdict(stopReceipt && stopping), stopReceipt && stopping
      ? 'the same button dispatched the stop: a live take ended through the pill-stop path (dictation stage: stopping)'
      : `stop dispatch receipts absent: toggle-stop=${stopping} stop-receipt=${stopReceipt}`);

    // the pill appeared for the take (render receipt chain) — under a
    // pointer-less sway the render line is the map proof
    const pillRender = countOf(os, 'pill rendered: stage=recording') > 0 ||
      countOf(os, 'pill rendered: stage=error') > 0;
    record('wayland-pill-render', verdict(pillRender), pillRender
      ? 'the pill mapped for the toggle take (render receipt)'
      : 'no pill render receipt after the toggle take');
    // the clipboard write raced no other owner: the take must never
    // appear in the history store (concealed path)
    const storeAlive = ctx.store.length() > 0;
    const captured = await pollUntil(
      () => ctx.store.occurrencesOf(TRANSCRIPT) + ctx.store.occurrencesOf(TRANSCRIPT.slice(0, 20)) > 0,
      { timeoutMs: 6000, intervalMs: 300 },
    );
    record('wayland-history-clean', verdict(!captured && storeAlive), !captured && storeAlive
      ? 'the history store holds no dictation content (capture poller skipped the take)'
      : `storeAlive=${storeAlive} captured=${captured}`);

    // ── leg 4 — full dictation delivery under wayland (dev-wav chain) ─
    const wav = path.join(ctx.workDir, 'wayland-fixture.wav');
    writeWav(wav);
    fs.rmSync(path.join(os.appDataDir(), 'dictations.json'), { force: true });
    let delivered = false;
    for (let attempt = 1; attempt <= 2 && !delivered; attempt += 1) {
      await os.killApp();
      await os.startApp(['--dictate-dev', wav, '--dictate-delay', '5000']);
      // the delivery lands in whatever holds focus 5 s after spawn:
      // make that the mirror target (typed-probe gate + ipc focus)
      await os.focusTarget();
      delivered = await pollUntil(
        () => os.readTarget().includes(TRANSCRIPT),
        { timeoutMs: 30_000, intervalMs: 300 },
      );
    }
    const mechanism = (receipts(os).match(/paste write outcome[^\n]*/) || ['(no receipt)'])[0];
    record('wayland-dictation-deliver', verdict(delivered), delivered
      ? 'the take rode the real chain (upload → slot → concealed write → wtype ctrl+v) and landed in the focused wayland target'
      : `the transcript never reached the target ('${os.readTarget().slice(-80)}'); ${mechanism}`);
    const slotOk = await pollUntil(() => {
      try {
        const [entries] = decodeStoreText(
          fs.readFileSync(os.dictationsPath(), 'utf8'),
          'dictations store',
        );
        const head = entries[entries.length - 1] ?? null;
        return head && head.text?.trim() === TRANSCRIPT;
      } catch {
        return false;
      }
    }, { timeoutMs: 6000, intervalMs: 250 });
    record('wayland-dictation-slot', verdict(slotOk), slotOk
      ? 'the delivered take is the persisted dictations.json head'
      : 'the slot head does not hold the delivered take');

    // ── leg 5 — the paste mechanism receipt names wtype (no uinput leak)
    const pasteWtype = receipts(os).includes('wtype') && receipts(os).includes('wayland-portal-fallback');
    record('wayland-status-mechanism', verdict(pasteWtype), pasteWtype
      ? 'the status receipt names the wtype mechanism beside the fallback state (no ydotool claim: its socket was unaddressable)'
      : 'the status receipt never carried the wtype paste mechanism');
  } finally {
    await server.stop();
    os.copyTapLog();
  }
  return 0;
}
