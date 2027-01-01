// linux-scenarios.mjs — the Linux flow scenarios, ported beat-for-beat
// from the former e2e-linux.sh: chord release IS the paste on the stream
// model, walk/digit beats ride the held chord, query keys land in the
// focused mirror as scratch (readbacks are endsWith, the clipboard stays
// exact). The shared core scenarios (capture, uiRenders, dedupeCap,
// image, duplicate) come from scenarios.mjs.
import { pollUntil, sleep } from '../lib/poll.mjs';
import { makeMinimalRedPng } from '../lib/red-png.mjs';
import dns from 'node:process';
import fs from 'node:fs';

// app-side paste receipt: 'paste write outcome: Ok' in the app's stdout
// log, only counting receipts past `after` bytes so an old one never
// satisfies a later beat
const pasteReceiptAfter = (os, after) =>
  pollUntil(() => {
    try {
      const body = fs.readFileSync(os.appStdoutPath(), 'utf8');
      return body.lastIndexOf('paste write outcome: Ok') > after;
    } catch {
      return false;
    }
  }, { timeoutMs: 12_000, intervalMs: 250 });
const stdoutLen = (os) => {
  try {
    return fs.readFileSync(os.appStdoutPath(), 'utf8').length;
  } catch {
    return 0;
  }
};

const textAt = (store, index) => store.textAt(index);
const endsWith = (actual, expected) => typeof actual === 'string' && actual.endsWith(expected);

export async function runLinux(ctx) {
  const { report } = ctx;
  const os = ctx.os;

  // E2E_ONLY=csv of scenario names runs only those legs (a local debug
  // filter): the adapter still wires everything; unnamed legs are
  // skipped through a no-op stub, so each leg's own preconditions read
  // honestly
  const only = (dns.env.E2E_ONLY || '').split(',').map((s) => s.trim()).filter(Boolean);
  const want = (name) => !only.length || only.includes(name);
  const gate = (asyncImpl, name) => (want(name) ? asyncImpl() : Promise.resolve(0));

  const capture = await import('../../scenarios.mjs');
  const core = {
    captureText: capture.captureText,
    uiRenders: capture.uiRenders,
    dedupeCap: capture.dedupeCap,
    imageCapture: capture.imageCapture,
  };

  await gate(() => core.captureText(ctx), 'capture-text');
  await gate(() => core.uiRenders(ctx), 'ui-renders');
  await gate(() => capture.duplicateLaunch(ctx), 'duplicate-launch');
  await gate(() => cancelPaste(ctx), 'cancel-paste');
  await gate(() => releasePaste(ctx), 'release-paste');
  await gate(() => walk(ctx), 'walk');
  await gate(() => searchPaste(ctx), 'search-paste');
  await gate(() => roundTrip(ctx), 'roundtrip');
  await gate(() => core.dedupeCap(ctx), 'dedupe-cap');
  await gate(() => core.imageCapture(ctx), 'image-capture');
  await gate(() => selfPasteGuard(ctx), 'self-paste-guard');
  await gate(() => capture.duplicateLaunch(ctx), 'duplicate-launch');
  // the dictation pill beats: pillBeats sets the stub server's endpoint
  // on dns.env and restarts the app, so the registration and the spawn
  // env line up (the endpoint is the app's spawn-inherited fact)
  const { pillBeats } = await import('../../pill-beats.mjs');
  await gate(() => pillBeats(ctx), 'pill');
  // the dev-wav dictation legs (issue #216): deliver → slot → concealed
  // write → suppression, then the registered-chord cancel/silence legs
  const { dictationBeats } = await import('../../dictation-beats.mjs');
  await gate(() => dictationBeats(ctx), 'dictation');
  // the dictation panel beats (#200): open-from-tray + mutation and
  // re-transcribe receipts, served by the harness dictation stub
  const { panelBeats } = await import('../../panel-beats.mjs');
  await gate(() => panelBeats(ctx), 'panel');
  // cold-state tier runs last: the wipe would starve item-hungry legs
  await gate(() => capture.freshInstall(ctx), 'fresh-install');
  os.copyTapLog();
  return 0;
}

// the documented cancel gesture with the bound key (Escape on Linux): bezel
// open with the chord held, Esc, then the chord released — nothing may
// paste and the bezel must actually close
async function cancelPaste(ctx) {
  const { resetTarget, chordOpen, waitBezelVisible, chordRelease, readTarget, bezelVisibleNow, shot } = ctx.os;
  await resetTarget();
  chordOpen();
  await shot('bezel-open.png');
  await waitBezelVisible();
  xdotoolKey(ctx, 'Escape');
  await chordRelease();
  const got = readTarget();
  const visible = await bezelVisibleNow();
  const ok = got === '' && visible === false;
  ctx.record('cancel-paste', ok ? 'pass' : 'fail', ok
    ? 'the bound cancel key disarmed the paste; chord release pasted nothing (readback empty, bezel closed)'
    : `readback '${got.slice(0, 80)}', bezel visible: ${visible} (want: no) — the cancel did not disarm the paste`);
  xdotoolKey(ctx, 'Escape');
  await pollUntil(async () => !(await bezelVisibleNow()), { timeoutMs: 2000, intervalMs: 150 }).catch(() => {});
}

// the headline Linux flow: chord opens the bezel with modifiers held, and
// the chord release — not Return — is the paste; asserts the paste arriving
// in the foreground target and the bezel closing
async function releasePaste(ctx) {
  const { resetTarget, chordOpen, waitBezelVisible, chordRelease, readTarget, bezelVisibleNow, store, shot } = ctx.os;
  await resetTarget();
  const expected = store.frontText();
  if (!expected) {
    ctx.record('release-paste', 'fail', "store's front item is not plain text");
    return;
  }
  chordOpen();
  const open = await waitBezelVisible();
  await shot('bezel-open.png');
  if (!open) {
    ctx.record('bezel-open', 'fail', 'bezel never became visible after the chord (want: true)', ['bezel-open.png']);
    return;
  }
  ctx.record('bezel-open', 'pass', 'chord with held modifiers opened the bezel (stream model)', ['bezel-open.png']);
  await chordRelease();
  const ok = await pollUntil(() => readTarget() === expected, { timeoutMs: 4000, intervalMs: 250 });
  const visible = await bezelVisibleNow();
  const got = readTarget();
  ctx.record('release-paste', ok && visible === false ? 'pass' : 'fail', ok && visible === false
    ? `chord release (not Return) pasted the selection '${expected}'; the bezel closed`
    : `readback '${got.slice(0, 120)}', wanted '${expected}', bezel visible: ${visible} (want: no) — the chord release did not paste`, ['bezel-open.png']);
  xdotoolKey(ctx, 'Escape');
  await pollUntil(async () => !(await bezelVisibleNow()), { timeoutMs: 2000, intervalMs: 150 }).catch(() => {});
}

// expected: one step back (Right) = the second-newest persisted item
async function walk(ctx) {
  const { resetTarget, chordOpen, waitBezelVisible, chordRelease, readTarget, store, shot , bezelVisibleNow } = ctx.os;
  await resetTarget();
  const expected = textAt(store, 1);
  if (expected === null) {
    ctx.record('walk-prev-paste', 'fail', 'store lacks a text item at position 2');
    xdotoolKey(ctx, 'Escape');
    return;
  }
  chordOpen();
  await waitBezelVisible();
  await shot('bezel-walk.png');
  xdotoolKey(ctx, 'Right');
  await chordRelease(); // the walk-paste release pastes the stepped-to item
  await pollUntil(() => readTarget() === expected, { timeoutMs: 4000, intervalMs: 250 });
  const got = readTarget();
  const ok = got === expected;
  ctx.record('walk-prev-paste', ok ? 'pass' : 'fail', ok
    ? `stepped once while the chord held, chord release pasted item 2: ${expected}`
    : `readback ${got.length} bytes, expected item 2 '${expected}' (readback: ${got.slice(0, 120)})`, ['bezel-walk.png']);
  xdotoolKey(ctx, 'Escape');
  await pollUntil(async () => !(await bezelVisibleNow()), { timeoutMs: 2000, intervalMs: 150 }).catch(() => {});
}

// query "alpha": chord, Tab disarms the paste, release, type the query,
// Return; the query keys also land in the focused mirror as scratch
async function searchPaste(ctx) {
  const { resetTarget, chordOpen, waitBezelVisible, chordRelease, readTarget, store, shot , bezelVisibleNow } = ctx.os;
  await resetTarget();
  const query = 'alpha';
  const expected = [...store.history()]
    .reverse()
    .find((item) => typeof item === 'string' && item.toLowerCase().includes(query));
  if (!expected) {
    ctx.record('search-paste', 'fail', `no history item contains query '${query}' — can't exercise search`);
    xdotoolKey(ctx, 'Escape');
    return;
  }
  chordOpen();
  await waitBezelVisible();
  xdotoolKey(ctx, 'Tab'); // chord-held Tab crosses the stream, disarms the paste
  await chordRelease();
  await shot('bezel-search.png');
  await xdotoolType(ctx, query);
  // the query lands in the focused mirror as scratch: wait for it before
  // Return (reactive, not a settle)
  await pollUntil(() => endsWith(readTarget(), query), { timeoutMs: 4000, intervalMs: 200 });
  xdotoolKey(ctx, 'Return');
  await pollUntil(() => endsWith(readTarget(), expected), { timeoutMs: 4000, intervalMs: 300 });
  const got = readTarget();
  const ok = endsWith(got, expected);
  ctx.record('search-paste', ok ? 'pass' : 'fail', ok
    ? `typed '${query}', bezel pasted the filtered match: ${expected}`
    : `readback '${got.slice(0, 120)}', expected filtered match '${expected}'`, ['bezel-search.png']);
  xdotoolKey(ctx, 'Escape');
  await pollUntil(async () => !(await bezelVisibleNow()), { timeoutMs: 2000, intervalMs: 150 }).catch(() => {});
}

async function roundTrip(ctx) {
  const { resetTarget, chordOpen, waitBezelVisible, chordRelease, clipRead, readTarget, store, clipWrite , bezelVisibleNow } = ctx.os;
  await resetTarget();
  // unrelated content on the clipboard first: the bridge's clipboard
  // write below must visibly change it
  clipWrite(`e2e-pre-trip-${Date.now() % 10000}`);
  await pollUntil(() => {
    const clip = clipRead();
    return clip !== '' && store.frontText() === clip;
  }, { timeoutMs: 5000, intervalMs: 300 });
  const expected = textAt(store, 1);
  if (expected === null) {
    ctx.record('paste-back-roundtrip', 'fail', 'store lacks a text item at position 2');
    xdotoolKey(ctx, 'Escape');
    return;
  }
  chordOpen();
  await waitBezelVisible();
  xdotoolKey(ctx, '2'); // chord-held digit crosses the stream: counter position 2
  // counter-display contract rides this existing beat: digit 2 must show
  // the 1-based counter 2/N (never 0-based, never wrapped) before the
  // paste — the 2026-12-23 paging ship was a 0-based counter behind a
  // passing walk; this adds zero new injection surface
  const n = store.length();
  const counterOk = await pollUntil(() => (ctx.os.lastViewLine?.() || '').includes(`counter=2/${n}`), { timeoutMs: 4000, intervalMs: 200 });
  xdotoolKey(ctx, 'Return'); // Enter crosses the stream: paste
  await chordRelease(); // the arm is consumed: the release must stay a no-op
  await pollUntil(() => endsWith(readTarget(), expected), { timeoutMs: 4000, intervalMs: 250 });
  const got = readTarget();
  // the paste writes the clipboard before the target delivery arrives:
  // poll the pasteboard instead of trusting one read
  await pollUntil(() => clipRead() === expected, { timeoutMs: 4000, intervalMs: 400 });
  const clip = clipRead();
  const ok = endsWith(got, expected) && clip === expected && counterOk;
  ctx.record('paste-back-roundtrip', ok ? 'pass' : 'fail', ok
    ? `digit-2 counter showed 2/${n} (1-based) and the bezel pasted: ${expected}`
    : `counter receipt ${counterOk ? 'ok' : `missing (wanted counter=2/${n}, got '${(ctx.os.lastViewLine?.() || '').slice(-90)}')`}; clipboard '${clip.slice(0, 60)}' / readback '${got.slice(0, 120)}', wanted '${expected}'`);
  xdotoolKey(ctx, 'Escape');
  await pollUntil(async () => !(await bezelVisibleNow()), { timeoutMs: 2000, intervalMs: 150 }).catch(() => {});
}

// phase 2: move_pasted_to_top disabled; paste item 3 (digit 3). the app
// writes its own paste to the clipboard; the watcher must skip it —
// provable because with no guard the re-captured content would move to
// the front, and here it must not.
async function selfPasteGuard(ctx) {
  const { resetTarget, chordOpen, waitBezelVisible, chordRelease, clipWrite, clipRead, readTarget, killApp, startApp, writeSettings, store, bezelVisibleNow, focusTarget } = ctx.os;
  await killApp();
  writeSettings(8, false);
  // the clipboard may hold phase-1 leftovers (e.g. an image): harmless
  // text first so the fresh app's first capture is not an image
  clipWrite('e2e-phase2-reset');
  await startApp();
  if (!(await pollUntil(() => store.frontText() === 'e2e-phase2-reset', { timeoutMs: 4000, intervalMs: 250 }))) {
    ctx.record('self-paste-guard', 'fail', `setup: phase2-reset never captured (front=${store.frontText()})`);
    return;
  }
  for (const c of ['a', 'b', 'c', 'd']) {
    const text = `e2e-selfp-${c}`;
    clipWrite(text);
    await pollUntil(() => store.frontText() === text, { timeoutMs: 4000, intervalMs: 250 });
  }
  // the length invariant is captured after seeding: leftover items with
  // colliding names dedupe-move instead of appending, so a base taken
  // earlier over-counts
  const lenB = store.length();
  if (!(await pollUntil(() => store.frontText() === 'e2e-selfp-d', { timeoutMs: 5000, intervalMs: 250 }))) {
    ctx.record('self-paste-guard', 'fail', `setup: d never captured (front=${store.frontText()})`);
    return;
  }
  await focusTarget();
  // digit/Return misdelivery races: verify and re-issue the whole open +
  // counter + paste sequence (reset in between) until the clipboard holds
  // the pasted item — retry only pays on a miss
  let clip = '';
  let recOff = 0;
  for (let attempt = 0; attempt < 3; attempt += 1) {
    await resetTarget(); // every attempt starts from a verified-clean buffer
    chordOpen();
    await waitBezelVisible();
    // state-verified: re-issue the counter digit until the receipt shows
    // the selection standing on index 2, then Enter pastes it
    let jumped = false;
    // the armed paste auto-fires 1.5s after arming: the verify loop must
    // resolve inside the window
    for (let d = 0; d < 2 && !jumped; d += 1) {
      xdotoolKey(ctx, '3'); // counter position 3
      jumped = await pollUntil(() => (ctx.os.lastViewLine?.() || '').includes('selection=2'), { timeoutMs: 400, intervalMs: 150 });
    }
    const expected0 = store.textAt(2);
    recOff = stdoutLen(ctx.os);
    if (jumped) {
      xdotoolKey(ctx, 'Return');
      await pollUntil(() => clipRead() === expected0, { timeoutMs: 4000, intervalMs: 400 });
    }
    clip = clipRead();
    if (clip === expected0 && expected0 !== null) {
      break;
    }
  }
  // the 1.5s self-paste window is watched, never slept: a re-capture
  // flips the store front and the assertion below fails on the flip
  await pollUntil(() => store.frontText() !== 'e2e-selfp-d', { timeoutMs: 2500, intervalMs: 200 }).catch(() => {});
  await chordRelease(); // after the Return paste the arm is consumed
  // 1) passive first: clipboard holds the paste — polled, not sampled
  const expected = store.textAt(2);
  // 2) the store, read BEFORE any readback copy pollutes it
  const front = store.frontText();
  const cnt = store.occurrencesOf(expected ?? '\u0000');
  // 3) the foreground proof. '3' and Enter also land in the focused
  // mirror: a bounded ends-with poll, reactive like every other verdict.
  const got = await pollUntil(() => readTarget(), { timeoutMs: 5000, intervalMs: 300 })
    .then((v) => (endsWith(v, expected ?? '') ? v : readTarget()))
    .catch(() => readTarget());
  // the enigo-paste-back can leave the instrument's mirror blind while the
  // app-side receipt proves the paste — accept readback OR receipt evidence
  const pastedReceipt = await pasteReceiptAfter(ctx.os, recOff);
  const ok = (endsWith(got, expected) || clip === expected) && pastedReceipt
    && front === 'e2e-selfp-d' && cnt === 1 && store.length() === lenB;
  ctx.record('self-paste-guard', ok ? 'pass' : 'fail', ok
    ? `pasted '${expected}' confirmed in the target; the app's own paste was not re-captured`
    : `clip='${clip}', expected='${expected}', readback '${got.slice(0, 120)}', front='${front}', count=${cnt}, len=${store.length()} (base ${lenB}), receipt=${Boolean(pastedReceipt)}`);
  xdotoolKey(ctx, 'Escape');
}

// xdotool beat helpers (context carries the DISPLAY-bound adapter)
function xdotoolKey(ctx, key) {
  ctx.os.keyBeat?.(key);
}

async function xdotoolType(ctx, text) {
  ctx.os.typeBeat?.(text);
}

export { xdotoolKey, xdotoolType };
