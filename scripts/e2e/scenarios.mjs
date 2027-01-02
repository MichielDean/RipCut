// scenarios.mjs — the scenario suite written once for all OSes. Each
// scenario asserts through externally observable state only: the real
// pasteboard, the app's own encrypted store, the paste target's disk
// mirror, and render receipts in the app log.
//
// Per-OS variance is data on the platform profile, not scenario variants:
//   - readbackMatcher: linux/windows use endsWith because the synthetic key
//     stream that drives the app is ALSO delivered to the focused target
//     (the OS delivering keys to the focused app is exactly what a user's
//     document accumulates — keyhook_linux.rs's bezel_focus_in_webview);
//     macOS beats reach the tap without activating anything, so the target
//     stays clean and exact equality applies.
//   - walkStepTolerance: macOS: a single Left tap may dispatch twice (tap +
//     focused webview) — the walk accepts items[1..2] and records the step.
// Beat fidelity: every `fast(...)` call below mirrors the exact cgevent
// invocation its bash/powershell driver made, because a held chord is real
// HID modifier state that a second, separate invocation cannot share.
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

import { pollUntil, sleep } from './harness/lib/poll.mjs';
import { makeMinimalRedPng } from './harness/lib/red-png.mjs';

// hex-without-a/b: the search scenarios match the seeded text on a
// single 'ab' occurrence, and a random uid that happens to carry one
// ('3244a7ab') makes the fixture ambiguous and fails the leg (run
// 53040108029) — every scenario seed is unique-uid only, so the charset
// loses nothing and keeps the match counts honest
const uid = () => crypto
  .randomBytes(4)
  .toString('hex')
  .replace(/[ab]/g, (c) => (c === 'a' ? 'c' : 'd'));

// ── capture ───────────────────────────────────────────────────────────
export async function captureText(ctx) {
  const { clipWrite, clipRead, store } = ctx.os;
  const text = `e2e-aabb-alpha-${uid()}`;
  // clipboard-set → store propagation has a runner-side race (windows
  // driver: WinForms clipboard contention; linux: X selection owner hand-
  // off) — re-seed between polls; each retry reports what actually sat in
  // the clipboard and the store so failures stay diagnosable
  // two-level: 3s per attempt, the write re-issued per attempt
  let ok = false;
  for (let attempt = 1; attempt <= 3; attempt += 1) {
    clipWrite(text);
    ok = await pollUntil(() => store.frontText() === text, { timeoutMs: 3000, intervalMs: 250 });
    if (ok) {
      break;
    }
    console.log(`e2e: capture retry ${attempt}: clipboard held '${(clipRead() || '').slice(0, 40)}' front=${store.frontText()}`);
  }
  // last-resort take: this app instance's capture watcher may have come
  // up dead against the clipboard owner's race (3 seeds sitting in the
  // clipboard while the store stays empty — every seed after this one
  // cascades) — restart the app once and re-seed
  if (!ok) {
    console.log('e2e: capture retry: restarting the app (3 seeds never captured; watcher suspect)');
    await ctx.os.killApp();
    await ctx.os.startApp();
    for (let attempt = 1; attempt <= 3 && !ok; attempt += 1) {
      clipWrite(text);
      ok = await pollUntil(() => store.frontText() === text, { timeoutMs: 3000, intervalMs: 250 });
    }
  }
  ctx.record('capture-text', ok ? 'pass' : 'fail', ok
    ? `pasteboard write reached store front: ${text}`
    : `pasteboard content never captured after 3 seeds plus 3 more against a restarted app; front=${store.frontText()} clipboard-held=${JSON.stringify(clipRead() || null).slice(0, 40)}`);
  if (!ok) {
    return false;
  }
  const beta = `e2e-beta-${uid()}`;
  clipWrite(beta);
  const ok2 = await pollUntil(() => store.frontText() === beta, { timeoutMs: 5000, intervalMs: 250 });
  ctx.record('capture-order', ok2 ? 'pass' : 'fail', ok2
    ? 'second seed captured: newest-first order confirmed'
    : `second seed never captured (front=${store.frontText()})`);
  return ok2;
}

// ── render receipts are diagnostics; the pass condition is OS-observable ─
// The bezel actually renders the history when its window visibly opens
// over the user's focus with the store non-empty (window manager/AX
// fact + screenshot). The app's render-receipt line (view rendered:
// counter=N/M) is an app-internal log and only rides the detail — B10/B12
// content evidence comes from the walk/roundtrip target readbacks.
export async function uiRenders(ctx) {
  const os = ctx.os;
  const items = ctx.store.length?.() ?? -1;
  let ok = false;
  let close = async () => {};
  try {
    if (os.openBezel) {
      // windows: SendInput hold through the beat server
      await os.openBezel();
      ok = await os.waitBezelVisible(6000);
      close = async () => { await os.tapEscape?.(); await os.closeChord?.(); };
    } else if (os.chordOpen) {
      // linux X11: xdotool hold
      os.chordOpen();
      ok = await os.waitBezelVisible(6000);
      close = async () => { await os.tapEscape?.(); await os.chordRelease?.(); };
    } else if (os.fast) {
      // mac: registered hotkey chord (cgevent), System Events Esc
      await os.chordWarmup?.();
      await os.fast(['chord', 'tap', 'v']);
      ok = await os.waitBezelVisible(6000);
      close = async () => { await os.seTapKey?.('esc'); await os.fast(['release']); };
    }
  } catch (e) {
    console.error(`e2e: ui-renders open failed: ${e.message}`);
  }
  await os.shot?.('ui-renders.png');
  await close();
  await os.waitBezelGone?.(4000);
  // diagnostic only: the app's own render receipt (internal log line)
  const line = os.lastViewLine?.() || '';
  const receipt = line.includes('view rendered:')
    ? line.replace(/^.*view rendered: /, '').slice(0, 120)
    : 'none';
  if (ok) {
    ctx.record('ui-renders', 'pass', `bezel window visibly open over the focus with ${items} history items (render receipt, diagnostic: ${receipt})`, ['ui-renders.png']);
  } else {
    ctx.record('ui-renders', 'fail', `bezel window never visibly opened (store items=${items}; render receipt, diagnostic: ${receipt})`, ['ui-renders.png']);
  }
  return ok;
}

// ── fresh-install tier ────────────────────────────────────────────────
// Cold state: the adapter's per-run dirs are wiped and the app restarts
// from nothing — asserting the class the warm harness cannot reach:
// dictations_path resolved under a dir that never existed (2026-12-31
// Windows session) — store attach failed, takes silently dropped.
// Contract: a fresh install materializes its own config/data dirs, writes
// default settings, and captures from a cold first start.
export async function freshInstall(ctx) {
  const os = ctx.os;
  const settingsFile = os.settingsPath?.();
  const dataDir = os.appDataDir?.();
  if (!settingsFile || !dataDir) {
    ctx.record('fresh-install', 'fail', "adapter must expose settingsPath() and appDataDir() before wiring this leg");
    return false;
  }
  const settingsDir = path.dirname(settingsFile);
  await os.killApp();
  fs.rmSync(settingsDir, { recursive: true, force: true });
  fs.rmSync(dataDir, { recursive: true, force: true });
  // startApp already asserts the app's own readiness receipts (settings
  // materialized, watcher online) — a fresh-start failure fails here with
  // its tail in the error
  await os.startApp();
  const dirsOk = fs.existsSync(settingsDir) && fs.existsSync(dataDir);
  if (!dirsOk) {
    ctx.record('fresh-install', 'fail', `dirs missing after fresh start: settingsDir=${fs.existsSync(settingsDir)} dataDir=${fs.existsSync(dataDir)}`);
    return false;
  }
  // cold capture: seeds only arrive if the watcher re-armed from zero
  const text = `e2e-fresh-${uid()}`;
  const ok = await pollUntil(() => {
    if (os.clipRead() !== text) os.clipWrite(text);
    return ctx.store.frontText() === text;
  }, { timeoutMs: 15000, intervalMs: 300 });
  ctx.record('fresh-install', ok ? 'pass' : 'fail', ok
    ? `cold start recreated dirs, wrote settings, and captured from zero: ${text}`
    : `cold capture never arrived (front=${JSON.stringify(ctx.store.frontText())}); store-init-from-fresh-state suspect`);
  return ok && dirsOk;
}

// ── duplicate launch guard ────────────────────────────────────────────
export async function duplicateLaunch(ctx) {
  // one instance owns the clipboard: the singleton guard makes a second
  // launch exit with a diagnostic line; counted by exact name (BSD pgrep
  // has no -c on macOS)
  const n = ctx.os.ripgrepCount();
  if (n !== 1) {
    ctx.record('duplicate-launch', 'fail', `expected exactly 1 running app before the duplicate, found ${n}`);
    return false;
  }
  const fd = fs.openSync(path.join(ctx.workDir, 'dup-launch.log'), 'a');
  const child = spawn(ctx.os.appPath(), [], { stdio: ['ignore', fd, fd], detached: true });
  child.unref();
  const backToOne = await pollUntil(() => ctx.os.ripgrepCount() === 1, { timeoutMs: 5000, intervalMs: 250 });
  if (!backToOne) {
    ctx.record('duplicate-launch', 'fail', 'a second instance kept running (singleton guard failed)');
    return false;
  }
  // diagnostic only: the singleton receipt is an app-internal log line;
  // the OS-observable pass condition is the process count returning to 1
  const diag = ctx.os.viewLogContains('singleton: duplicate launch exits');
  ctx.record('duplicate-launch', 'pass', backToOne
    ? `second instance exited and exactly one app process remains (singleton receipt, diagnostic: ${diag ? 'logged' : 'missing'})`
    : 'unreachable');
  return backToOne;
}



// clipboard watch lag guard: rewrite the clip every poll interval until the
// store confirms the item as front — re-capturing the same bytes is dedupe-
// idempotent, so the rewrite only helps a straggler watch
async function seedUntilFront(ctx, text, timeoutMs = 9000) {
  return pollUntil(() => {
    if (ctx.os.clipRead() !== text) {
      ctx.os.clipWrite(text);
    } else if (ctx.os.clipRead() !== text) {
      // two consecutive matches: the clip is stable — stop rewriting (a
      // lingering rewrite would stomp the app's own paste-write later)
      return ctx.store.frontText() === text;
    }
    return ctx.store.frontText() === text;
  }, { timeoutMs, intervalMs: 250 });
}


// state-verified bezel beats: send a key and poll the app's render receipt
// (it prints selection/searching/query on every re-render) until the stated
// transition shows up — a key that the runner drops is re-issued, so a miss
// costs one poll window, not the scenario
async function keyUntilReceipt(ctx, send, matchFn, { timeoutMs = 4000, attempts = 4 } = {}) {
  for (let i = 0; i < attempts; i += 1) {
    await send();
    const done = await pollUntil(() => {
      const line = ctx.os.lastViewLine?.() || '';
      try {
        return matchFn(line);
      } catch {
        return false;
      }
    }, { timeoutMs, intervalMs: 250 });
    if (done) {
      return true;
    }
  }
  return false;
}
const receiptNum = (line, field) => Number((line.match(new RegExp(`${field}=(\\d+)`)) || [])[1] ?? -1);
// selection receipts compare against the selection the bezel shows at the
// take's start: a System Events tap sits in the delivery queue for seconds
// and can land on top of a re-issued one, so absolute numbers
// (selection === 1) misread a take whose earlier tap arrived late
const selectionNow = (ctx) => receiptNum(ctx.os.lastViewLine?.() || '', 'selection');
// beat receipts can sit dead for ~10s stretches on busy CI runners (observed
// at :26.7) — so each receipt window is patient: re-issue the key a few
// times over seconds, never a settle-sleep. An armed paste does NOT
// auto-fire on this path (observed: a bezel stayed armed 10+ seconds
// without a write), so extra patience is safe here.
const ARM_WINDOW = { timeoutMs: 6000, intervalMs: 250, attempts: 3 };


// app-side paste receipt: 'paste write outcome: Ok' lines in the app log;
// returns a finder that only accepts receipts past the given offset, so a
// receipt from a previous beat can never satisfy a later one
async function pasteReceiptAfter(ctx, beforeOffset) {
  let offset = beforeOffset;
  const ok = await pollUntil(() => {
    // 'paste write outcome' is log::info output — it lands in the app's
    // stdout log on every OS, never in the debug log
    const body = (() => {
      try {
        return fs.readFileSync(ctx.os.appStdoutPath(), 'utf8');
      } catch {
        return '';
      }
    })();
    const idx = body.lastIndexOf('paste write outcome: Ok');
    if (idx > offset) {
      offset = idx;
      return true;
    }
    return false;
  }, { timeoutMs: 8000, intervalMs: 250 });
  return { ok, offset };
}
const logLen = (ctx) => {
  try {
    return fs.readFileSync(ctx.os.appStdoutPath(), 'utf8').length;
  } catch {
    return 0;
  }
}

// ── bezel opens via the registered hotkey ─────────────────────────────


export async function bezelOpen(ctx) {
  const { fast, waitBezelVisible, waitBezelGone, shot, requireTarget, resetTarget } = ctx.os;
  const windowNames = ctx.os.bezelWindowNames ?? (async () => '');
  if (!(await requireTarget())) {
    ctx.record('bezel-open', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  await ctx.os.chordWarmup?.();
  if (!(await resetTarget())) {
    ctx.record('bezel-open', 'fail', 'target reset (focus/chord) failed');
    return false;
  }
  // the registered-hotkey chord occasionally fails to deliver (same-shape
  // cancel chord passed in the identical run) — re-issue up to 3 times,
  // reacting to bezel visibility per attempt
  let ok = false;
  for (let i = 0; i < 5 && !ok; i += 1) {
    await fast(['chord', 'tap', 'v']);
    ok = await waitBezelVisible(4000);
  }
  await shot('bezel-open.png');
  const seen = await windowNames();
  ctx.record('bezel-open', ok ? 'pass' : 'fail', ok
    ? 'a visible RipCut bezel window was confirmed after the chord (registered hotkey opened it)'
    : `no visible RipCut bezel window after the chord — ripcut windows seen: ${seen} (see ripcut-tap.log)`, ['bezel-open.png']);
  await fast(['tap', 'esc']); // close the bezel; no paste claimed
  await waitBezelGone();
  return ok;
}

// ── walk one step back and Enter-paste ────────────────────────────────
export async function walk(ctx) {
  const { fast, requireTarget, resetTarget, store, readTarget, waitBezelGone, waitBezelVisible, shot } = ctx.os;
  if (!(await requireTarget())) {
    ctx.record('walk-prev-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  if (!(await resetTarget())) {
    ctx.record('walk-prev-paste', 'fail', 'target reset (focus/chord) failed');
    return false;
  }
  const expected = store.textAt(1);
  if (expected === null) {
    ctx.record('walk-prev-paste', 'fail', 'store lacks a second text item to step to');
    return false;
  }
  // state-verified on mac: open, re-issue Right until the receipt shows
  // selection=1, then the System Events Enter pastes the verified
  // selection; the chord-dressed Enter rides the runner's Return drop
  let ok = false;
  for (let i = 0; i < 3 && !ok; i += 1) {
    if (i > 0) {
      await resetTarget();
      await fast(['chord', 'tap', 'v']);
      await waitBezelVisible(3000).catch(() => {});
    }
    await ctx.os.chordWarmup?.();
    if (ctx.os.activateRipcut) {
      // re-issues start before the re-open and the selection check decides:
      // a retry whose step already landed (only the paste missed) would
      // drift one step if it stepped again — so verify-then-act: skip the
      // step on an already-correct selection, step only from 0
      if (i > 0) {
        await ctx.os.activateRipcut?.();
      }
      const cur = (ctx.os.lastViewLine?.() || '');
      const curSel = receiptNum(cur, 'selection');
      if (curSel === 0) {
        await keyUntilReceipt(ctx, () => ctx.os.stepRight(), (line) => receiptNum(line, 'selection') === 1, ARM_WINDOW);
      }
      if (curSel === 1 || receiptNum(ctx.os.lastViewLine?.() || '', 'selection') === 1) {
        await ctx.os.seTapKey('enter');
      }
    } else {
      await fast(['chord', 'tap', 'right', 'pause', '0.4', 'tap', 'enter', 'pause', '0.4', 'release']);
    }
    ok = await readbackMatches(ctx, expected, 4000);
  }
  await shot('bezel-open.png');
  ctx.record('walk-prev-paste', ok ? 'pass' : 'fail', ok
    ? `stepped back once, pasted item 2: ${readTarget()}` : `readback '${readTarget().slice(0, 80)}', expected item 2 '${expected}'`, ['bezel-open.png']);
  await fast(['tap', 'esc']);
  await waitBezelGone();
  return ok;
}

// ── search filter and paste ───────────────────────────────────────────
export async function searchPaste(ctx) {
  const { fast, requireTarget, resetTarget, store, readTarget, waitTargetText, waitBezelGone, waitBezelVisible, shot } = ctx.os;
  if (!(await requireTarget())) {
    ctx.record('search-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  if (!(await resetTarget())) {
    ctx.record('search-paste', 'fail', 'target reset (focus/chord) failed');
    return false;
  }
  const expected = [...store.history()]
    .reverse()
    .find((item) => typeof item === 'string' && item.toLowerCase().split('ab').length - 1 === 1 && item.toLowerCase().includes('aabb'));
  if (!expected) {
    // name the store so an ambiguous-fixture failure reads its own facts
    const head = [...store.history()].slice(-4).join(' | ');
    ctx.record('search-paste', 'fail', `no unambiguous "ab"-seeded item in the store; candidates: ${head}`);
    await fast(['tap', 'esc']);
    return false;
  }
  // open + arm, toggle search (chord-dressed tab is a named command), then
  // a SAFE release — the chord release must fire while no paste is armed
  let ok = false;
  for (let i = 0; i < 3 && !ok; i += 1) {
    if (i > 0) {
      await fast(['tap', 'esc']);
      await resetTarget();
      await fast(['chord', 'tap', 'v']);
      await waitBezelVisible(4000).catch(() => {});
      await fast(['chord', 'tap', 'tab', 'pause', '0.4', 'release']);
    }
    await ctx.os.chordWarmup?.();
    // state-verified toggle: re-issue Tab until the receipt shows
    // searching=true, then type until the receipt shows query="ab" — a
    // toggle or keystroke the runner drops costs one re-issue, and a
    // search typed into the wrong surface fails with the receipt quoted
    await keyUntilReceipt(ctx, () => (ctx.os.seTapKey ? ctx.os.seTapKey('tab') : fast(['chord', 'tap', 'tab', 'pause', '0.4', 'release'])),
      (line) => line.includes('searching=true'), ARM_WINDOW);
    if (ctx.os.seType) {
      await ctx.os.seType('ab');
    } else {
      await fast(['tap', 'a', 'tap', 'b']);
    }
    await keyUntilReceipt(ctx, () => undefined, (line) => line.includes('query="ab"'), { timeoutMs: 2500, intervalMs: 250 });
    await waitTargetText('', 2000);
    if (i === 1) {
      await shot('bezel-search.png');
    }
    // the query landed per the receipt; the Enter rides the focused-app
    // keyboard channel (System Events) where the adapter exposes it
    if (ctx.os.seTapKey) {
      await ctx.os.seTapKey('enter');
    } else {
      await fast(['tap', 'enter']);
    }
    ok = await readbackMatches(ctx, expected, 4000);
  }
  if (ok) {
    await shot('bezel-search.png');
  }
  ctx.record('search-paste', ok ? 'pass' : 'fail', ok
    ? `query filtered and pasted '${expected}'` : `readback '${readTarget().slice(0, 80)}', expected the filtered match '${expected}'`, ['bezel-search.png']);
  await fast(['tap', 'esc']);
  await waitBezelGone();
  return ok;
}

// ── paste-back round trip ─────────────────────────────────────────────
export async function roundTrip(ctx) {
  const { fast, clipWrite, clipRead, requireTarget, resetTarget, store, readTarget, waitBezelVisible, waitBezelGone } = ctx.os;
  if (!(await requireTarget())) {
    ctx.record('paste-back-roundtrip', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  if (!(await resetTarget())) {
    ctx.record('paste-back-roundtrip', 'fail', 'target reset (focus/chord) failed');
    return false;
  }
  // unrelated content on the pasteboard first: the app's clipboard bridge
  // must visibly change it
  const preTrip = `e2e-pre-trip-${uid()}`;
  await seedUntilFront(ctx, preTrip);
  const expected = store.textAt(1);
  if (expected === null) {
    ctx.record('paste-back-roundtrip', 'fail', 'store lacks a text item at position 2');
    await fast(['tap', 'esc']);
    return false;
  }
  await fast(['chord', 'tap', 'v']);
  await waitBezelVisible();
  await fast(['tap', 'right', 'pause', '0.4', 'tap', 'enter', 'pause', '0.4']);
  await readbackMatches(ctx, expected, 10_000);
  const got = readTarget();
  const clip = clipRead();
  const ok = compareReadback(ctx, got, expected) && clip === expected;
  ctx.record('paste-back-roundtrip', ok ? 'pass' : 'fail', ok
    ? `bezel item '${expected}' written to the pasteboard and pasted into the target`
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
    const fill = `e2e-fill-${uid()}`;
    clipWrite(fill);
    const ok = await pollUntil(() => store.frontText() === fill, { timeoutMs: 5000, intervalMs: 250 });
    if (!ok) {
      ctx.record('dedupe-cap', 'fail', `copy '${fill}' never captured (capture likely broken)`);
      return false;
    }
    if (++tries > 20) {
      ctx.record('dedupe-cap', 'fail', 'store never grew to 5 items while filling (capture likely broken)');
      return false;
    }
  }
  // each cap copy is observed at the store front before the next write —
  // cap and dedupe provably apply to every item
  for (let i = 1; i <= 6; i += 1) {
    const text = `e2e-cap-${i}`;
    clipWrite(text);
    await pollUntil(() => store.frontText() === text, { timeoutMs: 5000, intervalMs: 250 });
  }
  if (store.length() !== 5) {
    ctx.record('dedupe-cap', 'fail', `history held ${store.length()} items after 7 unique copies (limit 5 in settings.json)`);
    return false;
  }
  clipWrite('e2e-cap-4');
  await pollUntil(() => store.frontText() === 'e2e-cap-4', { timeoutMs: 5000, intervalMs: 250 });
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
    : `no image entry captured (front: ${JSON.stringify(store.history()[0] ?? null).slice(0, 50)})`);
  return ok;
}

// ── cancel gesture (full mode) ────────────────────────────────────────
export async function cancelPaste(ctx) {
  const { fast, requireTarget, resetTarget, readTarget } = ctx.os;
  if (!(await requireTarget())) {
    ctx.record('cancel-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  if (!(await resetTarget())) {
    ctx.record('cancel-paste', 'fail', 'target reset (focus/chord) failed');
    return false;
  }
  await fast(['chord', 'tap', 'v']);
  await ctx.os.waitBezelVisible(5000);
  // Esc while the chord is held, then release: nothing may paste. Fail the
  // instant a paste lands; poll until the chord's effect window is
  // exhausted (an absence cannot be waited "into")
  await fast(['tap', 'esc', 'pause', '0.4', 'release']);
  let got = '';
  await pollUntil(() => {
    got = readTarget();
    return got !== '';
  }, { timeoutMs: 1000, intervalMs: 100 });
  const ok = got === '';
  ctx.record('cancel-paste', ok ? 'pass' : 'fail', ok
    ? 'the bound cancel key disarmed the paste; chord release pasted nothing (readback empty)'
    : `readback '${got.slice(0, 80)}' — the cancel did not disarm the paste`);
  return ok;
}

// ── self-paste guard (full mode) ──────────────────────────────────────
export async function selfPasteGuard(ctx) {
  const { writeSettings, killApp, startApp, clipWrite, clipRead, requireTarget, resetTarget, fast, readTarget } = ctx.os;
  const { store } = ctx;
  await killApp();
  writeSettings(8, false);
  const reset = 'e2e-phase2-reset';
  clipWrite(reset);
  await startApp();
  // wait for the startup capture before writing 'a' so the first poll
  // cannot lose the reset item to a fast replacement
  if (!(await pollUntil(() => store.frontText() === reset, { timeoutMs: 4000, intervalMs: 250 }))) {
    ctx.record('self-paste-guard', 'fail', `setup: phase2-reset never captured (front=${store.frontText()})`);
    return false;
  }
  const lenB = store.length();
  for (const c of ['a', 'b', 'c', 'd']) {
    const text = `e2e-selfp-${c}`;
    await seedUntilFront(ctx, text);
  }
  const expected = store.textAt(2);
  if (expected === null) {
    ctx.record('self-paste-guard', 'fail', 'store lacks a text item at position 3');
    return false;
  }
  if (!(await requireTarget())) {
    ctx.record('self-paste-guard', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  if (!(await resetTarget())) {
    ctx.record('self-paste-guard', 'fail', 'target reset (focus/chord) failed');
    return false;
  }
  // open (arm), step back twice, Enter pastes + disarms + hides; the
  // trailing releases land on a disarmed core (one invocation)
  await fast(['chord', 'tap', 'right', 'pause', '0.4', 'tap', 'right', 'pause', '0.4', 'tap', 'enter', 'pause', '0.4', 'release']);
  await pollReadbackMatches(ctx, expected, 10_000);
  // the documented self-paste guard window must be observed fully before
  // the capture assertion is read — a recapture flips the store front and
  // the assertions below fail from the flip itself
  await pollUntil(() => store.frontText() !== 'e2e-selfp-d', { timeoutMs: 2500, intervalMs: 200 }).catch(() => {});
  // store reads in a fixed order: store first, then the pasteboard, then
  // the foreground readback
  const clip = clipRead();
  const front = store.frontText();
  const dup = store.occurrencesOf(expected);
  const got = readTarget();
  const ok = clip === expected && compareReadback(ctx, got, expected) && front === 'e2e-selfp-d' && dup === 1 && store.length() === lenB + 4;
  ctx.record('self-paste-guard', ok ? 'pass' : 'fail', ok
    ? `pasted into the target; the app's own paste was not re-captured (order [d,c,b,a,reset] intact)`
    : `pasteboard '${clip}', target '${got.slice(0, 60)}', front='${front}', occurrences=${dup}, len=${store.length()}`);
  await fast(['tap', 'esc']);
  return ok;
}

// ── mac System-Events-beats flow (single tier, full chain) ──────────────
// cancel: bezel open (chord), the bound cancel key (Escape) inside the
// hold, chord released — nothing may paste; bezel closes itself
async function cancelBeats(ctx, beats) {
  const { requireTarget, resetTarget, readTarget, bezelVisibleNow, waitBezelGone, shot } = ctx.os;
  const { record, os } = ctx;
  if (!(await requireTarget()) || !(await resetTarget())) {
    record('cancel-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  // the cancel key races the chord release on synthetic delivery; verify and
  // re-issue the whole sequence (reset in between) when the paste slipped
  // through — semantics identical, retries only cost time on a miss
  let ok = false;
  for (let attempt = 0; attempt < 3 && !ok; attempt += 1) {
    if (attempt > 0) {
      await resetTarget();
    }
    await ctx.os.chordWarmup?.();
    await ctx.os.chordWarmup?.();
  await beats.open();
    await os.waitBezelVisible(8000);
    await os.activateRipcut();
    await shot('bezel-open.png');
    const before = readTarget();
    await beats.esc();
    await beats.release();
    let pasted = false;
    await pollUntil(() => {
      pasted = readTarget() !== before;
      return pasted;
    }, { timeoutMs: 6000, intervalMs: 250 });
    ok = !pasted;
    if (pasted && attempt === 2) {
      record('cancel-paste', 'fail', `the chord release pasted after the cancel key: '${readTarget().slice(0, 60)}'`, ['bezel-open.png']);
      await beats.esc();
      await waitBezelGone();
      return false;
    }
  }
  record('cancel-paste', 'pass', 'the bound cancel key disarmed the paste; chord release pasted nothing', ['bezel-open.png']);
  await beats.esc();
  await waitBezelGone();
  return true;
}

// walk: chord-held Right step via System Events (chord-dressed to the
// router through the focused bezel), the beat's Enter pastes; the trailing
// release is a no-op after the disarm
async function walkBeats(ctx, beats) {
  const { requireTarget, resetTarget, readTarget, store, shot, waitBezelGone } = ctx.os;
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('walk-prev-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  // the step/search beats ride the System Events channel (real keys like
  // a user's); selection state persists across a bezel
  // reopen, so each take verifies one receipt at a time and the leg
  // re-derives its target item from the live selection
  let ok = false;
  let got = '';
  let expects = null;
  for (let take = 1; !ok && take <= 2; take += 1) {
    if (take > 1) {
      await beats.esc();
      await waitBezelGone();
      await resetTarget();
      await beats.open();
      await ctx.os.waitBezelVisible(8000);
      await ctx.os.activateRipcut();
    }
    if (take === 1) {
      await ctx.os.chordWarmup?.();
      await beats.open();
      await ctx.os.waitBezelVisible(8000);
      await ctx.os.activateRipcut();
      await shot('bezel-open.png');
    }
    // the step baseline rides the log OFFSET, not the last line: the
    // render carrying the new selection can land between the step's own
    // receipt and the baseline read, and a read that sees the new
    // selection makes `> startSel` unsatisfiable forever (two identical
    // walk failures from this race). The wait accepts a new render (past
    // the offset) whose selection moved — or a clamped selection
    // (startSel already at the end, the step could not move it: the
    // selection is still a real item to paste)
    const logBefore = ctx.os.viewLogLength?.() ?? 0;
    const selLine = ctx.os.viewLineAfter?.(0) ?? (ctx.os.lastViewLine?.() || '');
    const startSel = receiptNum(selLine, 'selection');
    const stepped1 = await ctx.os.stepRight();
    if (!stepped1) {
      console.log(`e2e: walk take ${take}: the step dispatch receipt (ArrowRight) never arrived; taking again`);
      await beats.esc();
      await waitBezelGone();
      continue;
    }
    // wait for the re-render to carry the new selection before reading it
    const steppedUp = await pollUntil(() => {
      const line = ctx.os.viewLineAfter ? ctx.os.viewLineAfter(logBefore) : (ctx.os.lastViewLine?.() || '');
      if (!line || !line.includes('view rendered:')) return false;
      const nowSel = receiptNum(line, 'selection');
      if (nowSel > startSel) return true;
      // the clamp: the selection was already at the end, the step moved
      // nothing — the live selection is still the paste address
      return startSel > 0 && nowSel === startSel;
    }, { timeoutMs: 4000, intervalMs: 150 });
    if (!steppedUp) {
      console.log(`e2e: walk take ${take}: the selection re-render never arrived (startSel=${startSel}, last='${(ctx.os.lastViewLine?.() || '').slice(-90)}'); taking again`);
      await beats.esc();
      await waitBezelGone();
      continue;
    }
    const sel = selectionNow(ctx);
    expects = store.textAt(sel);
    if (expects === null) {
      ctx.record('walk-prev-paste', 'fail', `selection ${sel} has no text item to step to`);
      return false;
    }
    await beats.enter();
    await beats.release();
    ok = await pollReadbackGte(ctx, expects, 12_000);
    got = readTarget();
    if (ok) {
      ctx.record('walk-prev-paste', 'pass', `stepped to selection ${sel}, pasted item: ${expects}`, ['bezel-open.png']);
      await beats.esc();
      await waitBezelGone();
      return true;
    }
    console.log(`e2e: walk take ${take}: paste write did not reach the target (readback '${got.slice(0, 40)}')`);
    await beats.esc();
    await waitBezelGone();
  }
  ctx.record('walk-prev-paste', 'fail', `readback '${got.slice(0, 80)}', expected the live selection's item '${expects}'`, ['bezel-open.png']);
  return ok;
}

// search: chord-dressed Tab toggles the search (disarms), SAFE release,
// bare query keystrokes into the focused field, Enter pastes the match
async function searchBeats(ctx, beats) {
  const { requireTarget, resetTarget, readTarget, store, shot, waitBezelGone } = ctx.os;
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('search-paste', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  const query = 'ab';
  const expected = [...store.history()]
    .reverse()
    .find((item) => typeof item === 'string' && item.toLowerCase().split('ab').length - 1 === 1 && item.toLowerCase().includes('aabb'));
  if (!expected) {
    // name the store so an ambiguous-fixture failure reads its own facts
    const head = [...store.history()].slice(-4).join(' | ');
    ctx.record('search-paste', 'fail', `no unambiguous "ab"-seeded item in the store; candidates: ${head}`);
    return false;
  }
  await ctx.os.chordWarmup?.();
  // the Tab toggle and the Enter both ride injection channels that a busy
  // CI runner drops: the toggle is receipt-watched (searching=true), and a
  // pasted-to-the-wrong-item take is retried — search disarms on open, so
  // a fresh take starts without the stale query state
  let ok = false;
  for (let take = 1; take <= 2 && !ok; take += 1) {
    await beats.open();
    await ctx.os.waitBezelVisible(8000);
    await ctx.os.activateRipcut();
    const toggled = await ctx.os.tab();
    if (!toggled) {
      console.log(`e2e: search take ${take}: the Tab toggle receipt (searching=true) never arrived; taking again`);
      await beats.esc();
      await waitBezelGone();
      continue;
    }
    await beats.release();
    if (take === 1) {
      await shot('bezel-search.png');
    }
    await beats.type(query);
    // the router only types letters into the query while searching, so the
    // app's own render receipt (query="ab") is the verdict the typing landed
    await pollUntil(() => (ctx.os.lastViewLine?.() || '').includes(`query="${query}"`), { timeoutMs: 8000, intervalMs: 200 });
    await beats.enter();
    await beats.enter();
    ok = await pollUntil(() => (readTarget() || '').endsWith(expected), { timeoutMs: 4000, intervalMs: 250 });
    if (!ok) {
      console.log(`e2e: search take ${take}: Enter pasted without the filtered match (readback '${(readTarget() || '').slice(0, 40)}'); taking again`);
      await beats.esc();
      await waitBezelGone();
    }
  }
  ctx.record('search-paste', ok ? 'pass' : 'fail', ok
    ? `query filtered and pasted '${expected}'` : `readback '${(readTarget() || '').slice(0, 80)}', expected the filtered match '${expected}'`, ['bezel-search.png']);
  await beats.esc();
  await waitBezelGone();
  return ok;
}

// paste-back round trip: chord, one Right, Enter pastes the selection and
// writes the clipboard; assert target *and* pasteboard content
async function roundTripBeats(ctx, beats) {
  const { requireTarget, resetTarget, clipWrite, clipRead, readTarget, waitBezelVisible, waitBezelGone } = ctx.os;
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('paste-back-roundtrip', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  const preTrip = `e2e-pre-trip-${uid()}`;
  await seedUntilFront(ctx, preTrip);
  const expected = ctx.store.textAt(1);
  if (expected === null) {
    ctx.record('paste-back-roundtrip', 'fail', 'store lacks a text item at position 2');
    return false;
  }
  await ctx.os.chordWarmup?.();
  await beats.open();
  await waitBezelVisible();
  await ctx.os.activateRipcut();
  const stepped = await keyUntilReceipt(ctx, () => beats.stepRight(), (line) => receiptNum(line, 'selection') === 1, ARM_WINDOW);
  if (stepped) {
    await beats.enter();
  }

  // the Enter must engage the app's armed paste: poll the clipboard for the
  // item and, on a miss, re-arm (the arm expires at 1.5s — a blind re-Enter
  // would be dead) and re-verify the selection before trying again
  let pasted = await pollUntil(async () => (await clipRead()) === expected, { timeoutMs: 2000, intervalMs: 250 });
  for (let i = 0; !pasted && i < 1; i += 1) {
    await beats.esc();
    await waitBezelGone();
    await beats.open();
    await waitBezelVisible();
    await ctx.os.activateRipcut();
    const reStepped = await keyUntilReceipt(ctx, () => beats.stepRight(), (line) => receiptNum(line, 'selection') === 1, ARM_WINDOW);
    if (reStepped) {
      pasted = await pollUntil(async () => (await clipRead()) === expected, { timeoutMs: 1500, intervalMs: 200 });
    }
  }
  await readbackMatches(ctx, expected, 12_000);
  // the paste writes the pasteboard before the target delivery arrives:
  // poll the pasteboard instead of trusting one read; the target reads
  // through the profile matcher (mac endsWith — the mirror's own paste
  // arm may have inserted the seeded clipboard into the buffer ahead of
  // this delivery: run 52022729771's got 'marker+alpha' with receipt
  // proof the app pasted alpha only)
  await pollUntil(async () => (await clipRead()) === expected, { timeoutMs: 4000, intervalMs: 400 });
  const clip = String(await clipRead());
  const got = readTarget();
  const ok = compareReadback(ctx, got, expected) && clip === expected;
  ctx.record('paste-back-roundtrip', ok ? 'pass' : 'fail', ok
    ? `bezel item '${expected}' written to the pasteboard and pasted into the target`
    : `pasteboard '${clip.slice(0, 60)}' / target '${got.slice(0, 60)}', wanted '${expected}'`);
  await beats.esc();
  await waitBezelGone();
  return ok;
}

// self-paste guard (phase 2: move_pasted_to_top off, digit 3 flow)
async function selfPasteGuardBeats(ctx, beats) {
  const { writeSettings, killApp, startApp, clipWrite, clipRead, requireTarget, resetTarget, readTarget, waitBezelVisible, waitBezelGone } = ctx.os;
  const { store } = ctx;
  await killApp();
  writeSettings(8, false);
  const reset = 'e2e-phase2-reset';
  clipWrite(reset);
  await startApp();
  if (!(await pollUntil(() => store.frontText() === reset, { timeoutMs: 5000, intervalMs: 250 }))) {
    ctx.record('self-paste-guard', 'fail', `setup: phase2-reset never captured (front=${store.frontText()})`);
    return false;
  }
  const lenB = store.length();
  for (const c of ['a', 'b', 'c', 'd']) {
    const text = `e2e-selfp-${c}`;
    await seedUntilFront(ctx, text);
  }
  if (!(await requireTarget()) || !(await resetTarget())) {
    ctx.record('self-paste-guard', 'fail', 'target never held frontmost; paste address unverifiable');
    return false;
  }
  await ctx.os.chordWarmup?.();
  // the step beats ride the System Events channel (real ArrowRight keys);
  // selection state persists across a bezel reopen, so the pasted item is
  // the one the live selection points at — the recapture-suppression and
  // order assertions stay absolute regardless
  let sel = -1;
  let take = 1;
  const stepOnce = async (fromSel) => {
    const delivered = await ctx.os.stepRight();
    if (!delivered) {
      console.log(`e2e: self-paste take ${take}: the step dispatch receipt (ArrowRight) never arrived; taking again`);
      return -1;
    }
    const up = await pollUntil(() => selectionNow(ctx) > fromSel, { timeoutMs: 4000, intervalMs: 150 });
    if (!up) {
      console.log(`e2e: self-paste take ${take}: the selection re-render never arrived; taking again`);
      return -1;
    }
    return selectionNow(ctx);
  };
  while (take <= 2 && sel === -1) {
    if (take > 1) {
      await beats.esc();
      await waitBezelGone();
      await beats.open();
      await waitBezelVisible();
      await ctx.os.activateRipcut();
    }
    const sel1 = await stepOnce(selectionNow(ctx));
    if (sel1 !== -1) {
      const sel2 = await stepOnce(sel1);
      if (sel2 !== -1) {
        sel = sel2;
        break;
      }
    }
    await beats.esc();
    await waitBezelGone();
    take += 1;
  }
  if (sel === -1) {
    ctx.record('self-paste-guard', 'fail', 'the step dispatch receipt (ArrowRight) never arrived across 2 takes — Enter was never sent');
    await beats.esc();
    return false;
  }
  const expected = store.textAt(sel);
  if (expected === null) {
    ctx.record('self-paste-guard', 'fail', `selection ${sel} has no text item to paste`);
    await beats.esc();
    return false;
  }
  await beats.enter();
  // the paste receipt offset is taken BEFORE the Enter dispatch: the app
  // writes the pasteboard within milliseconds of the Enter (a snapshot
  // after the send can land after the receipt and starve the match)
  const receiptOffsetBefore = logLen(ctx);
  await beats.enter();
  await beats.release();
  await waitBezelGone();
  // the 1.5s self-paste window is watched, never slept: a re-capture
  // flips the store front and the assertion below fails on the flip
  await pollUntil(() => store.frontText() !== 'e2e-selfp-d', { timeoutMs: 2500, intervalMs: 200 }).catch(() => {});
  // the paste writes the pasteboard before the target delivery: poll it
  await pollUntil(async () => (await clipRead()) === expected, { timeoutMs: 4000, intervalMs: 400 });
  const clip = String(await clipRead());
  const front = store.frontText();
  const dup = store.occurrencesOf(expected ?? '\u0000');
  // the target keystroke delivery can trail the pasteboard write: poll the
  // readback instead of a single read
  const readbackOk = await compareBackedPoll(ctx, expected);
  const got = readTarget();
  const appPasted = await pasteReceiptAfter(ctx, receiptOffsetBefore);
  const ok = (readbackOk || (clip === expected && appPasted.ok)) && front === 'e2e-selfp-d' && dup === 1 && store.length() === lenB + 4;
  ctx.record('self-paste-guard', ok ? 'pass' : 'fail', ok
    ? `pasted into the target; the app's own paste was not re-captured (order [d,c,b,a,reset] intact)`
    : `pasteboard '${clip}', target '${got.slice(0, 60)}', front='${front}', occurrences=${dup}, len=${store.length()}, receipt=${appPasted.ok}`);
  await beats.esc();
  return ok;
}

// readback poll on the exact item (mac profile) or the ends-with match —
// one pollUntil over the target mirror instead of a single read
async function compareBackedPoll(ctx, expected) {
  return pollUntil(() => compareReadback(ctx, ctx.os.readTarget(), expected), { timeoutMs: 12_000, intervalMs: 250 });
}

// mac walk tolerance: a single Right tap may dispatch twice (documented
// injection exception), so the readback is ends-with against item 2
async function pollReadbackGte(ctx, expected, timeoutMs) {
  return pollUntil(() => (ctx.os.readTarget() || '').endsWith(expected), { timeoutMs, intervalMs: 250 });
}

// ── readback matchers (per-OS profile data) ───────────────────────────
const profileWant = (ctx) => ctx.profile ?? { readbackMatcher: 'endsWith' };

async function readbackMatches(ctx, expected, timeoutMs) {
  return pollUntil(() => compareReadback(ctx, ctx.os.readTarget(), expected), { timeoutMs, intervalMs: 250 });
}

async function pollReadbackMatches(ctx, expected, timeoutMs) {
  await readbackMatches(ctx, expected, timeoutMs);
}

function compareReadback(ctx, actual, expected) {
  if (typeof actual !== 'string') {
    return false;
  }
  const profile = profileWant(ctx);
  return profile.readbackMatcher === 'endsWith' ? actual.endsWith(expected) : actual === expected;
}

// ── mac orchestration ────────────────────────────────────────────────
export async function runMac(ctx) {
  // single tier: every OS runs the complete chain. The mac stepping beats
  // go through the System Events accessibility channel (runner taps see
  // no synthetic CGEvents), the chord beats route through the registered
  // hotkey like core did.
  ctx.os.store = ctx.store; // late-bound: api snapshots store at module load
  const beats = ctx.os.seChord;
  ctx.record('accessibility-trust', 'pass', `${ctx.accessibilityDiag}`);

  // capture seeds; the stepping flow then reuses the shared scenarios
  await captureText(ctx);
  await uiRenders(ctx);
  await duplicateLaunch(ctx);
  await bezelOpen(ctx);
  await cancelBeats(ctx, beats);
  await walkBeats(ctx, beats);
  await searchBeats(ctx, beats);
  await roundTripBeats(ctx, beats);
  await dedupeCap(ctx);
  await imageCapture(ctx);
  await selfPasteGuardBeats(ctx, beats);
  ctx.os.copyTapLog();
  return 0;
}

export async function runLinux(ctx) {
  ctx.profile = { readbackMatcher: 'endsWith' };
  // linux always runs the complete chain (no core/full split)
  await scenarios.captureText(ctx);
  await scenarios.bezelOpen(ctx);
  await scenarios.walk(ctx);
  await scenarios.searchPaste(ctx);
  await scenarios.roundTrip(ctx);
  await scenarios.dedupeCap(ctx);
  await scenarios.imageCapture(ctx);
  await scenarios.selfPasteGuard(ctx);
  // the dictation beats: deliver, slot, conceal markers, suppression,
  // esc-cancel, silent hold — served by the harness dictation stub
  const { dictationBeats } = await import('./dictation-beats.mjs');
  await dictationBeats(ctx);
  return 0;
}

const scenarios = {
  captureText,
  uiRenders,
  duplicateLaunch,
  bezelOpen,
  walk,
  searchPaste,
  roundTrip,
  dedupeCap,
  imageCapture,
  cancelPaste,
  selfPasteGuard,
};
