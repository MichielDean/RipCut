// windows-scenarios.mjs — the Windows flow scenarios, ported
// beat-for-beat from the former e2e-windows.ps1: SendInput chords whose
// release pastes (Ctrl up first), chord-held taps for walk/digits, the
// search query typed bare, ends-with readbacks (the same key stream also
// lands in the focused mirror as scratch), and the no-stray-console
// check that is Windows-specific.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import dns from 'node:process';
import { pollUntil, sleep } from '../lib/poll.mjs';
import { makeMinimalRedPng } from '../lib/red-png.mjs';

const uid = () => Math.max(1, (dns.pid + Date.now()) % 10000).toString(16);

export async function runWindows(ctx) {
  const capture = await import('../../scenarios.mjs');
  ctx.profile = { readbackMatcher: 'endsWith' };

  await capture.captureText(ctx);
  await capture.uiRenders(ctx);
  await noStrayConsole(ctx);
  await cancelPaste(ctx);
  await duplicateLaunch(ctx);
  await bezelOpen(ctx);
  await walk(ctx);
  await searchPaste(ctx);
  await roundTrip(ctx);
  await dedupeCap(ctx);
  await imageCapture(ctx);
  await selfPasteGuard(ctx);
  // the dev-wav dictation legs (issue #216): deliver → slot → concealed
  // write → suppression, then the registered-chord cancel/silence legs
  const { dictationBeats } = await import('../../dictation-beats.mjs');
  await dictationBeats(ctx);
  ctx.os.copyTapLog();
  return 0;
}

function compareEndsWith(actual, expected) {
  return typeof actual === 'string' && actual.endsWith(expected);
}

// the app spawned its hook daemon by the time the first capture ran; any
// visible console it (or taskkill) left behind is the bug
async function noStrayConsole(ctx) {
  const r = await ctx.os.scanConsole();
  const ok = (r.result || '').length === 0;
  ctx.record('no-stray-console', ok ? 'pass' : 'fail', ok
    ? 'no visible console windows while the app and its helpers run'
    : `visible console window(s) present: ${r.result}`);
  return ok;
}

// the bound cancel key is Space (pinned in settings): bezel open, Space,
// chord release — nothing may paste
async function cancelPaste(ctx) {
  const { resetTarget, openBezel, waitBezelVisible, tap, closeChord, readTarget, tapEscape } = ctx.os;
  await resetTarget();
  await openBezel();
  await waitBezelVisible();
  const before = readTarget(); // the buffer after the reset (may hold residue)
  await tap('0x20'); // the bound cancel key: space
  await closeChord(); // release must be a no-op after a cancel
  const pasted = await pollUntil(() => readTarget() !== before, { timeoutMs: 6000, intervalMs: 250 });
  const got = readTarget();
  const ok = !pasted;
  ctx.record('cancel-paste', ok ? 'pass' : 'fail', ok
    ? 'the bound cancel key disarmed the paste; chord release pasted nothing'
    : `the chord release pasted after the cancel key: '${got.slice(0, 60)}'`);
  await tap('0x1B'); // defensive close under the escape binding
  return ok;
}

async function duplicateLaunch(ctx) {
  const before = ctx.os.ripgrepCount();
  if (before !== 1) {
    ctx.record('duplicate-launch', 'fail', `expected exactly 1 running ripcut before the duplicate, found ${before}`);
    return false;
  }
  const fd = fs.openSync(path.join(ctx.workDir, 'dup-launch.log'), 'a');
  const child = spawn(ctx.os.appPath(), [], { stdio: ['ignore', fd, fd], detached: true, env: dns.env });
  child.unref();
  const backToOne = await pollUntil(() => ctx.os.ripgrepCount() <= before, { timeoutMs: 4000, intervalMs: 250 });
  if (!backToOne) {
    ctx.record('duplicate-launch', 'fail', `a second instance kept running (${ctx.os.ripgrepCount()} after the guard window)`);
    return false;
  }
  const logged = ctx.os.viewLogContains('singleton: duplicate launch exits');
  ctx.record('duplicate-launch', logged ? 'pass' : 'fail', logged
    ? 'guard active: second instance exited, singleton diagnostic logged'
    : `second instance exited, but the singleton diagnostic line is missing from ${ctx.os.viewLogPath()}`);
  return logged;
}

async function bezelOpen(ctx) {
  const { resetTarget, openBezel, waitBezelVisible, closeChord, readTarget, shot } = ctx.os;
  await resetTarget();
  await openBezel();
  const visible = await waitBezelVisible();
  await shot('bezel-open.png');
  await closeChord(); // releases the selection (item 0) into the mirror target
  await pollUntil(() => readTarget() !== '', { timeoutMs: 10_000, intervalMs: 250 });
  ctx.record('bezel-open', visible ? 'pass' : 'fail', visible
    ? 'a visible RipCut window was enumerated right after the chord (SendInput chord seen by the global-shortcut layer)'
    : 'no visible RipCut window after the chord -- the opener hotkey never fired', ['bezel-open.png']);
  return visible;
}

async function walk(ctx) {
  const { resetTarget, openBezel, waitBezelVisible, tap, closeChord, readTarget, shot, tapEscape } = ctx.os;
  const before = ctx.os.readTarget();
  await resetTarget();
  const expected = ctx.store.textAt(1);
  if (expected === null) {
    ctx.record('walk-prev-paste', 'fail', 'store lacks a text item at position 2');
    return false;
  }
  await openBezel();
  await waitBezelVisible();
  await shot('bezel-walk.png');
  await tap('0x27'); // daemon steps back exactly once
  await sleep(150);
  await closeChord(); // ctrl release pastes the selection
  await pollUntil(() => compareEndsWith(readTarget(), expected), { timeoutMs: 4000, intervalMs: 250 });
  const got = readTarget();
  const ok = compareEndsWith(got, expected);
  ctx.record('walk-prev-paste', ok ? 'pass' : 'fail', ok
    ? `stepped once, pasted item 2: ${expected}` : `readback '${got.slice(0, 60)}', expected item 2 '${expected}'`, ['bezel-walk.png']);
  await tapEscape();
  return ok;
}

async function searchPaste(ctx) {
  const { resetTarget, openBezel, waitBezelVisible, tap, closeChord, readTarget, shot, tapEscape, typeText } = ctx.os;
  await resetTarget();
  const query = 'alpha';
  const expected = [...ctx.store.history()]
    .reverse()
    .find((item) => typeof item === 'string' && item.toLowerCase().includes(query));
  if (expected === undefined) {
    ctx.record('search-paste', 'fail', `no persisted item contains '${query}'`);
    return false;
  }
  await openBezel();
  await waitBezelVisible();
  await tap('0x09'); // daemon toggles search (paste-armed is cleared)
  await closeChord(); // releasing ctrl+shift is now paste-safe
  await typeText(query);
  await tap('0x0D');
  const ok = await ctx.os.waitTargetEndsWith(expected, 15_000);
  const got = readTarget();
  ctx.record('search-paste', ok ? 'pass' : 'fail', ok
    ? `typed '${query}', bezel pasted the filtered match: ${expected}`
    : `readback '${got.slice(0, 60)}', expected the filtered match '${expected}' pasted at the end`, ['bezel-search.png']);
  await tapEscape();
  return ok;
}

async function roundTrip(ctx) {
  const { resetTarget, clipWrite, clipRead, openBezel, waitBezelVisible, tap, closeChord, readTarget, tapEscape } = ctx.os;
  const preTrip = `e2e-pre-trip-${uid()}`;
  clipWrite(preTrip);
  const captured = await pollUntil(() => ctx.store.frontText() === preTrip, { timeoutMs: 5000, intervalMs: 250 });
  if (!captured) {
    ctx.record('paste-back-roundtrip', 'fail', `setup: pre-trip text never captured (front=${ctx.store.frontText()})`);
    return false;
  }
  await resetTarget();
  const expected = ctx.store.textAt(1);
  if (expected === null) {
    ctx.record('paste-back-roundtrip', 'fail', 'store lacks a text item at position 2');
    return false;
  }
  await openBezel();
  await tap('0x32'); // counter position 2: the second-newest item
  await closeChord(); // release-to-paste
  await pollUntil(() => compareEndsWith(readTarget(), expected), { timeoutMs: 4000, intervalMs: 250 });
  const got = readTarget();
  // the clipboard write lands before the target delivery: poll until the
  // pasteboard round-trips the expected text (or the deadline decides)
  const clip = await pollUntil(async () => (await clipRead()) === expected, { timeoutMs: 10_000, intervalMs: 400 }).then((r) => (r ? expected : clipRead()));
  const ok = compareEndsWith(got, expected) && String(clip) === expected;
  ctx.record('paste-back-roundtrip', ok ? 'pass' : 'fail', ok
    ? `bezel item '${expected}' written to the clipboard (buffer held pre-trip text before) and read back out of the mirror buffer`
    : `clipboard '${(clip || '').slice(0, 60)}' / mirror '${got.slice(0, 60)}', wanted '${expected}'`);
  await tapEscape();
  return ok;
}

async function dedupeCap(ctx) {
  const { clipWrite, store } = ctx.os;
  for (let fill = 0; store.length() < 5 && fill < 12; fill += 1) {
    const item = `e2e-fill-${fill}-${uid()}`;
    clipWrite(item);
    const ok = await pollUntil(() => store.frontText() === item, { timeoutMs: 5000, intervalMs: 250 });
    if (!ok) {
      ctx.record('dedupe-cap', 'fail', `setup: fill copy #${fill + 1} never captured (front=${store.frontText()})`);
      return false;
    }
  }
  for (let i = 1; i <= 6; i += 1) {
    const text = `e2e-cap-${i}`;
    clipWrite(text);
    const ok = await pollUntil(() => store.frontText() === text, { timeoutMs: 5000, intervalMs: 250 });
    if (!ok) {
      ctx.record('dedupe-cap', 'fail', `setup: cap write #${i} never captured`);
      return false;
    }
  }
  const len = store.length();
  if (len !== 5) {
    ctx.record('dedupe-cap', 'fail', `history held ${len} items after 7 unique copies (limit 5)`);
    return false;
  }
  clipWrite('e2e-cap-4');
  const recaptured = await pollUntil(() => store.frontText() === 'e2e-cap-4', { timeoutMs: 5000, intervalMs: 250 });
  if (!recaptured) {
    ctx.record('dedupe-cap', 'fail', 'setup: re-copy of cap-4 never captured');
    return false;
  }
  const front = store.frontText();
  const count4 = store.occurrencesOf('e2e-cap-4');
  const ok = front === 'e2e-cap-4' && count4 === 1 && store.length() === 5;
  ctx.record('dedupe-cap', ok ? 'pass' : 'fail', ok
    ? 'cap enforced at 5; re-copied item moved to front without duplicating'
    : `re-copy check: front=${front} occurrences=${count4} len=${store.length()}`);
  return ok;
}

async function imageCapture(ctx) {
  const { clipWritePng, store } = ctx.os;
  const png = makeMinimalRedPng(path.join(ctx.workDir, 'cap-red.png'));
  const err = await clipWritePng(png);
  if (err) {
    ctx.record('image-capture', 'fail', `clipboard image write failed after 4 STA attempts: ${err}`);
    return false;
  }
  const ok = await pollUntil(() => {
    const front = store.history()[0];
    if (!(front && typeof front === 'object' && 'image' in front)) {
      return false;
    }
    try {
      return fs.statSync(path.join(ctx.os.appDataDir(), 'images', `${front.image}.png`)).size > 0;
    } catch {
      return false;
    }
  }, { timeoutMs: 5000, intervalMs: 300 });
  ctx.record('image-capture', ok ? 'pass' : 'fail', ok
    ? 'clipboard image captured and persisted next to stores.json'
    : `no image entry captured after a real image write (front=${JSON.stringify(store.history()[0]).slice(0, 50)})`);
  return ok;
}

// phase 2: move_pasted_to_top disabled; paste item 3 (digit 3). the app
// writes its own paste to the clipboard; the watcher must skip it
async function selfPasteGuard(ctx) {
  const { writeSettings, killApp, startApp, clipWrite, resetTarget, openBezel, waitBezelVisible, tap, closeChord, readTarget, tapEscape, clipRead } = ctx.os;
  const { store } = ctx;
  await killApp();
  writeSettings(8, false);
  clipWrite('e2e-phase2-reset');
  await startApp();
  if (!(await pollUntil(() => store.frontText() === 'e2e-phase2-reset', { timeoutMs: 4000, intervalMs: 250 }))) {
    ctx.record('self-paste-guard', 'fail', `setup: phase2-reset never captured (front=${store.frontText()})`);
    return false;
  }
  // the seed phase rides two levels, mirroring captureText's shape: one
  // full pass over the seeds, then — when the capture watcher lost a
  // clip under the rapid re-seed churn (run 53158019245: 'e2e-selfp-c'
  // never captured, third in the sequence) — an app restart clears the
  // watcher state and the whole set re-seeds from scratch
  const seedSet = ['a', 'b', 'c', 'd'].map((c) => `e2e-selfp-${c}`);
  let seeded = true;
  for (const text of seedSet) {
    clipWrite(text);
    const ok = await pollUntil(() => store.frontText() === text, { timeoutMs: 5000, intervalMs: 250 });
    if (!ok) {
      seeded = false;
      console.error(`e2e: self-paste guard: re-seeding from scratch ('${text}' never captured; front=${store.frontText()})`);
      break;
    }
  }
  if (!seeded) {
    await killApp();
    await startApp();
    for (const c of ['a', 'b', 'c', 'd']) {
      const text = `e2e-selfp-${c}`;
      clipWrite(text);
      const ok = await pollUntil(() => store.frontText() === text, { timeoutMs: 5000, intervalMs: 250 });
      if (!ok) {
        ctx.record('self-paste-guard', 'fail', `setup: '${text}' never captured after a restart (front=${store.frontText()})`);
        return false;
      }
    }
  }
  const expected = store.textAt(2);
  if (expected === null) {
    ctx.record('self-paste-guard', 'fail', 'store lacks a text item at position 3');
    return false;
  }
  await resetTarget();
  await openBezel();
  await waitBezelVisible();
  await tap('0x33'); // counter position 3
  await tap('0x0D'); // Enter crosses the stream: paste
  // the 1.5s self-paste window is watched, never slept: a re-capture
  // flips the store front and the assertion below fails on the flip
  await pollUntil(() => store.frontText() !== 'e2e-selfp-d', { timeoutMs: 2500, intervalMs: 200 }).catch(() => {});
  await closeChord(); // after the Enter paste the arm is consumed
  // order: clipboard, then the store, then the foreground readback
  await pollUntil(async () => (await clipRead()) === expected, { timeoutMs: 10_000, intervalMs: 400 });
  const clip = String(await clipRead());
  const front = store.frontText();
  const cnt = store.occurrencesOf(expected);
  const got = readTarget();
  const ok = clip === expected && compareEndsWith(got, expected) && front === 'e2e-selfp-d' && cnt === 1 && store.length() === 5;
  ctx.record('self-paste-guard', ok ? 'pass' : 'fail', ok
    ? `pasted into the target; the app's own paste was not re-captured (order intact)`
    : `clip='${clip}', readback '${got.slice(0, 60)}', front='${front}', count=${cnt}, len=${store.length()}`);
  await tapEscape();
  return ok;
}
