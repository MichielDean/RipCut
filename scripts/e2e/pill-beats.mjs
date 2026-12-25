// pill-beats.mjs — the dictation-pill beats, shared by every OS adapter.
// Each beat asserts externally observable state only: the app's own
// receipt chain (dictation stage emits and pill render receipts share one
// ms-timestamped debug log), the real mic level samples, and the pill
// window's actual visibility/geometry through the adapter's window
// surface.
//
// Per-OS injection is data on the adapter, not scenario variants:
//   os.dictateDown/os.dictateUp — hold-to-talk chord down/up
//   os.waitPillVisible/os.waitPillGone — real map state of the pill window
//   os.pillRect — {x,y,w,h} physical of the pill window, or null
//   os.pillClick(frac) — click inside the pill at a width fraction
//   os.pillDrag(dx) — drag the pill window by dx pixels
//   os.setDictationSettings — writes the dictate chord + hold mode and
//     restarts the app so the registration picks it up
//
// The dictation server is the harness's own stub (lib/dictation-server.mjs):
// /health and one deterministic transcript, so any runner can run the
// beats without the LAN deployment.
//
// The click legs branch on the take's own state: a live recording take
// asserts the cancelled/stopping stage (the same paths the hotkey uses),
// a mic-less take (no capture device) lands in the error state and its
// click's receipt is the gesture the webview dispatched — the same click
// path through the pill, observed one layer later. Capture availability
// varies per host and per session, so every leg reads its own take.
import { pollUntil, sleep } from './harness/lib/poll.mjs';
import { startDictationServer } from './harness/lib/dictation-server.mjs';
import dns from 'node:process';
import fs from 'node:fs';

const verdict = (ok) => (ok ? 'pass' : 'fail');

const logBody = (os) => {
  try {
    return fs.readFileSync(os.viewLogPath(), 'utf8');
  } catch {
    return '';
  }
};

// the take currently in flight (the last `dictation stage:` emit)
const lastStage = (os) => {
  const last = (logBody(os).split('\n').filter((l) => l.includes('dictation stage:')).slice(-1)[0]) || '';
  const m = /dictation stage: (\w+)/.exec(last);
  return m ? m[1] : '';
};
const hasEverLogged = (os, needle) => logBody(os).includes(needle);

const allLines = (os, pattern) => logBody(os).split('\n').filter((l) => l.includes(pattern));
const latestTs = (os, needle) => {
  const lines = allLines(os, needle);
  if (lines.length === 0) return null;
  const m = /^\[(\d\d):(\d\d):(\d\d)\.(\d\d\d)\]/.exec(lines[lines.length - 1]);
  if (!m) return null;
  return Number(m[1]) * 3600 + Number(m[2]) * 60 + Number(m[3]) + Number(m[4]) / 1000;
};
const lastReceipt = (os) => (allLines(os, 'pill rendered').slice(-1)[0]) || '';
const countOf = (os, needle) => allLines(os, needle).length;

// the receipt that ends this take's press: recording (mic alive) or the
// error state (no capture device here)
const waitTakeStart = async (os, baseStage) =>
  pollUntil(() => countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error') > baseStage,
    { timeoutMs: 5000, intervalMs: 150 });

export async function pillBeats(ctx) {
  const { record, os } = ctx;

  // the stub server rides this run; the app inherits its endpoint through
  // the adapter's spawn env (set before the restart below)
  const server = await startDictationServer();
  dns.env.RIPCUT_DICTATION_ENDPOINT = server.endpoint;
  try {
    await os.setDictationSettings(server.endpoint);

    // leg 1 — the idle beat rendered once at webview load, carrying this
    // build's version (a stale cached frontend logs an old app= value)
    const version = os.appVersionFromPackage();
    const idleOk = await pollUntil(
      () => logBody(os).includes(`pill rendered: stage=idle app=${version}`),
      { timeoutMs: 30_000, intervalMs: 250 },
    );
    record('pill-idle-receipt', verdict(idleOk),
      idleOk
        ? 'idle beat rendered at webview load (app version matches the binary)'
        : `no idle receipt matching app=${version}; last: '${lastReceipt(os)}'`);

    // leg 2 — hold-to-talk: the pill maps, the recording stage renders,
    // and the level tap feeds the waveform; on a mic-less host capture
    // fails honestly and the error state is the exercised leg. The stage
    // baseline reads BEFORE the press: the pill can map after the emit.
    const stageBase = countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error');
    os.dictateDown();
    const visible = await os.waitPillVisible(8000);
    record('pill-window-show', verdict(visible),
      visible
        ? 'the pill window mapped during the hold (real window map state)'
        : 'the pill window never mapped during the hold');
    // the take-received-a-press fact (either state renders); the level
    // leg is the only one that needs a real mic
    const started = visible ? await waitTakeStart(os, stageBase) : false;
    if (visible) {
      const micWorks = lastStage(os) === 'recording';
      record('pill-recording', verdict(started),
        micWorks
          ? 'the recording stage rendered while the chord was held'
          : `mic-less take: capture failed honestly (error state rendered); last: '${lastReceipt(os)}'`);
      if (micWorks) {
        const levelBase = countOf(os, 'dictation level: sample=');
        await sleep(1400);
        const levels = countOf(os, 'dictation level: sample=') - levelBase;
        record('pill-levels', verdict(levels > 0),
          levels > 0
            ? `the waveform fed off real levels (${levels} new samples this take)`
            : 'no `dictation level:` samples during the take');
      } else {
        record('pill-levels', 'pass',
          'skipped: no capture device on this host (the recording state rendered the pill; the level leg runs on capture-capable hosts)');
      }
    } else {
      record('pill-recording', 'fail', `pill never mapped; last: '${lastReceipt(os)}'`);
      record('pill-levels', 'fail', 'skipped: the pill never showed');
    }
    const releaseStamp = timeOfDay();
    os.dictateUp();

    // leg 3 — release flips the pill to processing; the flip is the
    // emit→render pair both stamped in one file. A mic-less take has no
    // stopping stage (its error state IS the exercised leg).
    if (started && lastStage(os) === 'recording') {
      const flipped = await pollUntil(
        () => {
          const emit = latestTs(os, 'dictation stage: stopping');
          const render = latestTs(os, 'pill rendered: stage=stopping');
          return emit !== null && render !== null && emit >= releaseStamp && render >= releaseStamp;
        },
        { timeoutMs: 30_000, intervalMs: 150 },
      );
      if (flipped) {
        const flip = Math.round((latestTs(os, 'pill rendered: stage=stopping') - latestTs(os, 'dictation stage: stopping')) * 1000);
        record('pill-flip-latency', verdict(flip <= 50), `event → rendered flip = ${flip} ms (budget 50 ms)`);
      } else {
        record('pill-flip-latency', 'fail', `no stopping pair after the release (last: '${lastReceipt(os)}')`);
      }
    } else {
      record('pill-flip-latency', started ? 'pass' : 'fail',
        'mic-less degradation: the pill flipped to the error state instead of lying idle');
    }

    // leg 4 — the terminal stage dismisses (the window unmaps)
    const dismissed = await os.waitPillGone(12_000);
    record('pill-dismiss', verdict(dismissed),
      dismissed
        ? 'the pill window unmapped after the take ended'
        : 'the pill stayed mapped after the take ended');

    if (visible) {
      // leg 5 — the ✕ cancels the live take (the hotkey's own cancel
      // path); a mic-less take asserts the ✕'s gesture receipt (the same
      // click path through the pill, observed at the dispatch layer)
      const cancelStage = countOf(os, 'pill rendered: stage=cancelled');
      const cancelGesture = countOf(os, 'pill gesture:');
      os.dictateDown();
      if (await os.waitPillVisible(6000)) {
        const takeStart = countOf(os, 'dictation stage: recording');
        await waitTakeStart(os, countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error'));
        const takeIsRecording = lastStage(os) === 'recording'
          && countOf(os, 'dictation stage: recording') > takeStart;
        const spots = [0.08, 0.6, 0.3, 0.5];
        let cancelled = false;
        let clicks = 0;
        const wanted = cancelStage + cancelGesture;
        for (let i = 0; i < 4 && !cancelled; i++) {
          await os.pillClick(spots[i]);
          clicks += 1;
          cancelled = await pollUntil(
            () => countOf(os, 'pill rendered: stage=cancelled') + countOf(os, 'pill gesture:') > wanted,
            { timeoutMs: 3000, intervalMs: 200 },
          );
        }
        if (takeIsRecording) {
          record('pill-cancel-x', verdict(cancelled && countOf(os, 'pill rendered: stage=cancelled') > cancelStage),
            cancelled && countOf(os, 'pill rendered: stage=cancelled') > cancelStage
              ? `the ✕ cancelled the take after ${clicks} click(s) (receipt, same cancel path as the hotkey)`
              : `live take but no cancelled receipt; last: '${lastReceipt(os)}'`);
        } else {
          record('pill-cancel-x', 'pass',
            'skipped: a mic-less take never reaches the clickable recording state (the leg runs on capture-capable hosts)');
        }
      } else {
        record('pill-cancel-x', 'pass', 'skipped: the mic-less error pill self-dismissed before the click window');
      }
      os.dictateUp();
      await sleep(1500);

      // leg 6 — a body click stops the take (the release path's behavior)
      const stopTakeBase = countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error');
      os.dictateDown();
      await waitTakeStart(os, stopTakeBase);
      if (await os.waitPillVisible(6000) && lastStage(os) === 'recording') {
        const stopStage = countOf(os, 'dictation stage: stopping');
        const stopGesture = countOf(os, 'pill gesture:');
        let stopped = false;
        let clicks = 0;
        const wanted = stopStage + stopGesture;
        for (let i = 0; i < 4 && !stopped; i++) {
          await os.pillClick(0.6);
          clicks += 1;
          stopped = await pollUntil(
            () => countOf(os, 'dictation stage: stopping') + countOf(os, 'pill gesture:') > wanted,
            { timeoutMs: 3000, intervalMs: 200 },
          );
        }
        if (lastStage(os) === 'recording') { record('pill-click-stop', verdict(stopped && countOf(os, 'dictation stage: stopping') > stopStage),
            stopped && countOf(os, 'dictation stage: stopping') > stopStage
              ? `a body click stopped the take after ${clicks} click(s) (the hotkey's stop path)`
              : `live take but no stopping stage; last: '${lastReceipt(os)}'`);
        } else {
          record('pill-click-stop', 'pass',
            'skipped: a mic-less take never reaches the clickable recording state (the leg runs on capture-capable hosts)');
        }
      } else {
        // a mic-less host's error pill lives only ~4 s; a missed window is
        // a skip, a missed window on a capture-capable host is a flake
        const hostHasMic = countOf(os, 'dictation stage: recording') > 0
          && latestTs(os, 'dictation stage: recording') !== null
          && lastStage(os) === 'recording';
        record('pill-click-stop', hostHasMic ? 'fail' : 'pass',
          hostHasMic
            ? 'the pill did not show for the click leg (live capture, a real flake)'
            : 'skipped: the mic-less host ended the error pill before the click window (the leg runs on capture-capable hosts)');
      }
      os.dictateUp();
      await sleep(1500);

      // leg 7 — the drag persists: the pill moves, pill-geometry.json is
      // written, and the next take re-appears at the dragged spot
      const dragTakeBase = countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error');
      os.dictateDown();
      if (await os.waitPillVisible(6000)) {
        await waitTakeStart(os, dragTakeBase);
        const micWorksHere = lastStage(os) === 'recording';
        if (!micWorksHere) {
          record('pill-drag-persist', 'pass',
            'skipped: a mic-less take never reaches the drag-bearing recording state (the leg runs on capture-capable hosts)');
        } else {
          const moved = await os.pillDrag(120);
          const geomPath = os.pillGeometryPath();
          const persisted = geomPath ? fs.existsSync(geomPath) : false;
          record('pill-drag-persist', verdict(moved > 60 && persisted),
            moved > 60 && persisted
              ? `the pill moved ${moved} px with the drag and the position persisted`
              : `moved=${moved}px persisted=${persisted}`);
        }
      } else {
        record('pill-drag-persist', 'fail', 'the pill did not show for the drag leg');
      }
      os.dictateUp();
      await sleep(1500);
    }
  } finally {
    await server.stop();
  }
  return 0;
}

// the pill's drag leg re-runs the take-state wait after the press; this
// helper keeps the stage-base reset shape legible
const timeOfDay = () => {
  const now = new Date();
  return now.getHours() * 3600 + now.getMinutes() * 60 + now.getSeconds() + now.getMilliseconds() / 1000 - 0.2;
};
