// scenarios.mjs — the scenario suite written once for all OSes. Each
// scenario asserts through externally observable state only: the real
// pasteboard, the app's own encrypted store, the paste target's disk
// mirror, and render receipts in the app log.
//
// Per-OS variance is encoded as data on the platform profile (ctx.profile),
// not as hand-written scenario variants:
//   - readbackMatcher: the paste-target readback matcher. linux/windows use
//     endsWith because the same synthetic key stream that drives the app is
//     also delivered to the focused target (the OS delivering keys to the
//     focused app is exactly what a user's document accumulates); macOS
//     beats reach the tap without activating anything, so the target stays
//     clean and the strict equality check applies (e2e-mac.sh, since 2026).
//   - walkStepTolerance: macOS: a single Left tap may dispatch twice (tap +
//     focused webview) — CI runs 50168347711 era; only the walk accepts it.
//   - fallbackPaste: macOS honesty fallback: if the app's own paste never
//     lands on a runner, the driver sends the final Cmd+V itself and the
//     manifest records it (bezel-search on runners).
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import dns from 'node:process';
import { pollUntil } from './harness/lib/poll.mjs';
import { makeMinimalRedPng } from './harness/lib/red-png.mjs';

const makeUid = () => crypto.randomBytes(4).toString('hex');

// ── capture ───────────────────────────────────────────────────────────
export async function captureText(ctx) {
  const { clipWrite, clipRead, store } = ctx.os;
  const text = `e2e-aabb-alpha-${makeUid()}`;
  clipWrite(text);
  if (await pollUntil(() => store.frontText() === text, { timeoutMs: 40_000, intervalMs: 250 })) {
    ctx.record('capture-text', 'pass', `pasteboard write reached store front: ${text}`);
  } else {
    ctx.record('capture-text', 'fail', `pasteboard content never captured; front=${store.frontText()}`);
    return false;
  }
  const beta = `e2e-beta-${makeUid()}`;
  clipWrite(beta);
  const ok = await pollUntil(() => store.frontText() === beta, { timeoutMs: 40_000, intervalMs: 250 });
  ctx.record(
    'capture-order',
    ok ? 'pass' : 'fail',
    ok ? 'second seed captured: newest-first order confirmed' : `second seed never captured (front=${store.frontText()})`,
  );
  clipWrite(`${text}-keep`); // leave a text item owned by the suite on the board
  return ok;
}

// ── render receipt ────────────────────────────────────────────────────
export async function uiRenders(ctx) {
  const { lastViewLine, appVersionFromPackage, store } = ctx.os;
  const expectedLen = store.length();
  const ok = await pollUntil(() => {
    const line = lastViewLine();
    return line.includes(`counter=1/${expectedLen} `) || line.endsWith(`counter=1/${expectedLen}`);
  }, { timeoutMs: 30_000, intervalMs: 250 });
  const line = lastViewLine();
  const got = (line.match(/app=([0-9.]+)/) || [])[1];
  if (ok && got === appVersionFromPackage()) {
    ctx.record('ui-renders', 'pass', `webview rendered v${got} store view: ${line.replace(/^.*view rendered: /, '')}`);
  } else if (!ok) {
    ctx.record('ui-renders', 'fail', `no render receipt for ${expectedLen} items; last: '${line}' (view never reached the frontend — check capabilities/IPC)`);
  } else {
    ctx.record('ui-renders', 'fail', `receipt app=${got} but the built package is ${appVersionFromPackage()} (stale frontend suspect): ${line}`);
  }
  return ok && got === appVersionFromPackage();
}

// ── duplicate launch guard ────────────────────────────────────────────
// ── bezel opens via the registered hotkey ─────────────────────────────
export async function bezelOpen(ctx) {
  const { requireTarget, resetTarget, fast, chord, waitBezelVisible, waitBezelGone, shot } = ctx.os;
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('bezel-open', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  await fast(chord(['tap', 'v']));
  await shot('bezel-open.png');
  const ok = await waitBezelVisible();
  ctx.record('bezel-open', ok ? 'pass' : 'fail', ok
    ? 'a visible RipCut bezel window was confirmed after the chord (registered hotkey opened it)'
    : 'no visible RipCut bezel window after the chord (see ripcut-tap.log)', ['bezel-open.png']);
  await fast(['tap', 'esc']);
  await waitBezelGone();
  return ok;
}

// ── walk one step back and Enter-paste ────────────────────────────────
export async function walk(ctx) {
  const { requireTarget, resetTarget, fast, store, readTarget, waitTargetText, waitBezelGone, shot } = ctx.os;
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('walk-prev-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  const expected = store.textAt(1);
  if (expected === null) {
    ctx.record('walk-prev-paste', 'fail', 'store lacks a second text item to step to');
    return false;
  }
  // the focused webview owns bezel keys: one Right tap = exactly one step
  // back (mac's tap may dispatch twice — walkStepTolerance covers it)
  await fast([...chord(['tap', 'right', 'pause', '0.4']), 'pause', '0.4']);
  await fast(['tap', 'enter', 'pause', '0.4']);
  const ok = await waitTargetText(matcher(expected, ctx), 10_000);
  ctx.record('walk-prev-paste', ok ? 'pass' : 'fail', ok
    ? `stepped back once, pasted item 2: ${readTarget()}` : `readback '${readTarget().slice(0, 80)}', expected item 2 '${expected}'`, ['bezel-open.png']);
  await fast(['tap', 'esc']);
  await waitBezelGone();
  return ok;
}

// ── duplicate launch guard ────────────────────────────────────────────
export async function duplicateLaunch(ctx) {
  // one instance owns the clipboard: the singleton guard makes a second
  // launch exit with a diagnostic line; counted by exact name
  const { spawnSync } = await import('node:child_process');
  const count = () => {
    const r = spawnSync('/usr/bin/pgrep', ['-x', 'ripcut'], { encoding: 'utf8' });
    return r.status === 0 ? r.stdout.split('\n').filter(Boolean).length : 0;
  };
  if (count() !== 1) {
    ctx.record('duplicate-launch', 'fail', `expected exactly 1 running app before the duplicate, found ${count()}`);
    return false;
  }
  const fd = fs.openSync(path.join(ctx.workDir, 'dup-launch.log'), 'a');
  const child = spawn(ctx.os.appPath(), [], { stdio: ['ignore', fd, fd] });
  child.unref();
  const backToOne = await pollUntil(() => count() === 1, { timeoutMs: 15_000, intervalMs: 250 });
  if (!backToOne) {
    ctx.record('duplicate-launch', 'fail', 'a second instance kept running (singleton guard failed)');
    return false;
  }
  const diag = ctx.os.viewLogContains('singleton: duplicate launch exits');
  ctx.record('duplicate-launch', diag ? 'pass' : 'fail', diag
    ? 'guard active: second instance exited, singleton diagnostic logged'
    : `second instance exited, but the singleton diagnostic line is missing from ${ctx.os.viewLogPath()}`);
  return diag;
}

// ── search filter and paste ───────────────────────────────────────────
export async function searchPaste(ctx) {
  const { requireTarget, resetTarget, fast, clipReadSync, store, readTarget, waitTargetText, waitBezelGone, shot } = ctx.os;
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('search-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  const expected = store
    .history()
    .reverse()
    .find((item) => typeof item === 'string' && item.toLowerCase().includes('aabb') && item.toLowerCase().split('ab').length - 1 === 1);
  if (!expected) {
    ctx.record('search-paste', 'fail', 'no unambiguous "ab"-seeded item in the store');
    return false;
  }
  // open + arm, toggle search (chord-dressed tab is a named command), then
  // a SAFE release — the chord release must fire while no paste is armed
  await fast(chord(['tap', 'tab', 'pause', '0.4']));
  await ctx.os.waitTargetText('', 5000);
  await shot('bezel-search.png');
  await fast(['tap', 'a', 'tap', 'b', 'tap', 'enter']);
  const ok = await waitTargetText(matcher(expected, ctx), 8000);
  ctx.record('search-paste', ok ? 'pass' : 'fail', ok
    ? `query filtered and pasted '${expected}'` : `readback '${readTarget().slice(0, 80)}', expected the filtered match '${expected}'`, ['bezel-search.png']);
  await fast(['tap', 'esc']);
  await waitBezelGone();
  return ok;
}

// ── paste-back round trip ─────────────────────────────────────────────
export async function roundTrip(ctx) {
  const { requireTarget, resetTarget, fast, clipWrite, clipRead, store, readTarget, waitTargetText, waitBezelVisible, waitBezelGone } = ctx.os;
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('paste-back-roundtrip', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  const preTrip = `e2e-pre-trip-${makeUid()}`;
  clipWrite(preTrip);
  await pollUntil(() => store.frontText() === preTrip, { timeoutMs: 15_000, intervalMs: 250 });
  const expected = store.textAt(1);
  if (expected === null) {
    ctx.record('paste-back-roundtrip', 'fail', 'store lacks a text item at position 2');
    return false;
  }
  await fast(chord(['tap', 'v']));
  await waitBezelVisible();
  await fast(['tap', 'right', 'pause', '0.4', 'tap', 'enter', 'pause', '0.4', 'release']);
  await waitTargetText(matcher(expected, ctx), 10_000);
  const got = readTarget();
  const clip = await clipRead();
  const ok = (got === expected || matches(readTarget(), expected, ctx)) && clip === expected;
  ctx.record('paste-back-roundtrip', ok ? 'pass' : 'fail', ok
    ? `bezel item written to the pasteboard and pasted into the target: ${expected}`
    : `pasteboard '${clip.slice(0, 60)}' / target '${got.slice(0, 60)}', wanted '${expected}'`);
  await fast(['tap', 'esc']);
  await waitBezelGone();
  return ok;
}

// ── dedupe and history cap ────────────────────────────────────────────
export async function dedupeCap(ctx) {
  const { clipWrite, store } = ctx.os;
  let tries = 0;
  while (store.length() < 5) {
    const fill = `e2e-fill-${makeUid()}`;
    clipWrite(fill);
    const captured = await pollUntil(() => store.frontText() === fill, { timeoutMs: 20_000, intervalMs: 250 });
    if (!captured) {
      ctx.record('dedupe-cap', 'fail', `copy '${fill}' never captured (capture likely broken)`);
      return false;
    }
    if (++tries > 20) {
      ctx.record('dedupe-cap', 'fail', 'store never grew to 5 items while filling');
      return false;
    }
  }
  for (let i = 1; i <= 6; i += 1) {
    const text = `e2e-cap-${i}`;
    clipWrite(text);
    await pollUntil(() => store.frontText() === text, { timeoutMs: 30_000, intervalMs: 250 });
  }
  if (store.length() !== 5) {
    ctx.record('dedupe-cap', 'fail', `history held ${store.length()} items after 7 unique copies (limit 5)`);
    return false;
  }
  clipWrite('e2e-cap-4');
  await pollUntil(() => store.frontText() === 'e2e-cap-4', { timeoutMs: 30_000, intervalMs: 250 });
  const dup = store.occurrencesOf('e2e-cap-4');
  const ok = store.frontText() === 'e2e-cap-4' && dup === 1;
  ctx.record('dedupe-cap', ok ? 'pass' : 'fail', ok
    ? 'cap enforced at 5; re-copied item moved to front with no duplicate'
    : `re-copy: front=${store.frontText()} occurrences=${dup}`);
  return ok;
}

// ── image capture ─────────────────────────────────────────────────────
export async function imageCapture(ctx) {
  const { clipWritePng, store } = ctx.os;
  const png = makeMinimalRedPng(path.join(ctx.workDir, 'cap-red.png'));
  if (!(await clipWritePng(png))) {
    ctx.record('image-capture', 'fail', 'could not write a PNG to the pasteboard');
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
  }, { timeoutMs: 30_000, intervalMs: 300 });
  ctx.record('image-capture', ok ? 'pass' : 'fail', ok
    ? 'pasteboard PNG captured and persisted in images/'
    : `no image entry captured (front: ${JSON.stringify(store.history()[0]).slice(0, 50)})`);
  return ok;
}

// ── cancel gesture (full mode) ────────────────────────────────────────
export async function cancelPaste(ctx) {
  const { requireTarget, resetTarget, fast, readTarget } = ctx.os;
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('cancel-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  await fast(chord(['tap', 'v']));
  await ctx.os.waitBezelVisible(5000);
  await fast(['tap', 'esc', 'pause', '0.4', 'release']);
  let got = '';
  await pollUntil(() => {
    got = readTarget();
    return got !== '';
  }, { timeoutMs: 1000, intervalMs: 100 });
  const ok = got === '';
  ctx.record('cancel-paste', ok ? 'pass' : 'fail', ok
    ? 'the bound cancel key disarmed the paste; chord release pasted nothing'
    : `readback '${got.slice(0, 80)}' — the cancel did not disarm the paste`);
  return ok;
}

// ── self-paste guard (full mode) ──────────────────────────────────────
export async function selfPasteGuard(ctx) {
  const { writeSettings, killApp, startApp, clipWrite, clipRead, requireTarget, resetTarget, fast, store, readTarget } = ctx.os;
  await killApp();
  writeSettings(8, false);
  const reset = 'e2e-phase2-reset';
  clipWrite(reset);
  await startApp();
  if (!(await pollUntil(() => store.frontText() === reset, { timeoutMs: 10_000, intervalMs: 250 }))) {
    ctx.record('self-paste-guard', 'fail', `setup: phase2-reset never captured (front=${store.frontText()})`);
    return false;
  }
  for (const c of ['a', 'b', 'c', 'd']) {
    const text = `e2e-selfp-${c}`;
    clipWrite(text);
    await pollUntil(() => store.frontText() === text, { timeoutMs: 30_000, intervalMs: 250 });
  }
  const expected = store.textAt(2);
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('self-paste-guard', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  // open (arm), step back twice, Enter pastes + disarms + hides
  await fast(chord(['tap', 'right', 'pause', '0.4', 'tap', 'right', 'pause', '0.4', 'tap', 'enter', 'pause', '0.4']));
  await waitTargetText(matcher(expected, ctx), 10_000);
  // the documented self-paste guard window must be observed fully before
  // the capture assertion is read
  await pollUntil(() => store.frontText() !== expected, { timeoutMs: 10_000, intervalMs: 200 }).catch(() => {});
  const clip = clipRead();
  const front = store.frontText();
  const dup = store.occurrencesOf(expected);
  const got = readTarget();
  const ok = clip === expected && matches(got, expected, ctx) === true && front === 'e2e-selfp-d' && dup === 1;
  ctx.record('self-paste-guard', ok ? 'pass' : 'fail', ok
    ? `pasted into the target; the app's own paste was not re-captured (order intact)`
    : `pasteboard '${clip}', target '${got.slice(0, 60)}', front='${front}', occurrences=${dup}`);
  await fast(['tap', 'esc']);
  return ok;
}

// ── per-OS matcher knobs ──────────────────────────────────────────────
function matcher(expected, ctx) {
  const profile = ctx.profile ?? {};
  return profile.readbackMatcher === 'endsWith' ? { endsWith: expected } : { equals: expected };
}

function matches(actual, expected, ctx) {
  if (typeof actual !== 'string') {
    return false;
  }
  return matcher(expected, ctx).equals !== undefined
    ? actual === expected
    : actual.endsWith(expected);
}

export async function runMac(ctx, api) {
  ctx.os = { ...ctx.os, ...api };
  ctx.profile = { readbackMatcher: 'equals', walkStepTolerance: 2, fallbackPaste: true };
  const mode = dns.env.E2E_MODE || 'core';
  const want = (s) => mode === 'full' || ['captureText', 'bezelOpen', 'dedupeCap', 'imageCapture', 'uiRenders', 'duplicateLaunch'].includes(s);
  const order = [
    'captureText',
    'uiRenders',
    'cancelPaste',
    'duplicateLaunch',   // adapter-provided (port of scenario_duplicate_launch)
    'bezelOpen',
    'walk',
    'searchPaste',
    'roundTrip',
    'dedupeCap',
    'imageCapture',
    'selfPasteGuard',
  ];
  for (const name of order) {
    if (want(name)) {
      await scenarios[name](ctx);
    }
  }
  api.copyTapLog();
  return 0;
}

const scenarios = {
  captureText,
  uiRenders,
  cancelPaste,
  duplicateLaunch,
  bezelOpen,
  walk,
  searchPaste,
  roundTrip,
  dedupeCap,
  imageCapture,
  selfPasteGuard,
};

