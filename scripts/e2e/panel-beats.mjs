// panel-beats.mjs — the dictation history panel beats (#200), shared by
// every OS adapter. The panel is a tray-opened window; no runner can reach
// a tray menu, so the beats ride `--panel-open` — the tray item's own show
// path, fired at startup. States assert through the view-receipt chain
// (ripcut-debug.log render/mutation/re-transcribe receipts) and the
// dictations.json store file the app persists to. Keyboard routes the
// actions (r / Delete / c / a / s keys land in the focused panel webview
// and fire the same handlers the buttons do), so no beat depends on click
// geometry; every beat polls its receipt, no hard sleeps.
//
// Per-OS injection is data on the adapter: os.waitPanelVisible /
// os.panelRect / os.panelKey (linux; adapters without them skip honestly,
// the same degradation the pill legs document).
import { pollUntil } from './harness/lib/poll.mjs';
import { startDictationServer } from './harness/lib/dictation-server.mjs';
import fs from 'node:fs';
import path from 'node:path';
import { decodeStoreText } from './store_read.js';

const verdict = (ok) => (ok ? 'pass' : 'fail');

const SEED_TRANSCRIPT = 'e2e panel seeded take';
const REDO_TRANSCRIPT = 'e2e panel re-transcribed take';

// a fresh render receipt is the webview-loaded gate: keys pressed before
// the first receipt land in no webview (map != focus-ready)
const waitPanelReadyViewLog = async (os) =>
  pollUntil(() => countOf(os, 'panel rendered:') > 0, { timeoutMs: 15_000, intervalMs: 200 });

function writeWav(file, seconds = 1.2) {
  const rate = 16000;
  const count = Math.round(rate * seconds);
  const data = Buffer.alloc(count * 2);
  for (let i = 0; i < count; i += 1) {
    data.writeInt16LE(Math.round(Math.sin(i / 8) * 5000), i * 2);
  }
  const h = Buffer.alloc(44);
  h.write('RIFF', 0); h.writeUInt32LE(36 + data.length, 4); h.write('WAVE', 8);
  h.write('fmt ', 12); h.writeUInt32LE(16, 16); h.writeUInt16LE(1, 20); h.writeUInt16LE(1, 22);
  h.writeUInt32LE(rate, 24); h.writeUInt32LE(rate * 2, 28); h.writeUInt16LE(2, 32); h.writeUInt16LE(16, 34);
  h.write('data', 36); h.writeUInt32LE(data.length, 40);
  fs.writeFileSync(file, Buffer.concat([h, data]));
}

const readIf = (p) => {
  try {
    return fs.readFileSync(p, 'utf8');
  } catch {
    return '';
  }
};

const appReceiptBody = (os) =>
  `${readIf(os.appStdoutPath())}\n${readIf(os.viewLogPath())}`;
const countOf = (os, needle) =>
  appReceiptBody(os).split('\n').filter((l) => l.includes(needle)).length;
const latestReceipt = (os, needle) =>
  appReceiptBody(os).split('\n').filter((l) => l.includes(needle)).slice(-1)[0] || '';

// the store file's entries array — what the app persisted, read as-is
// waitPanelReadyViewLog (module top) then panelKey; a lost first
// keystroke (X11 focus handoff) re-presses after a bounded poll —
// each press is the same gesture the user sends, never a sleep
// press a key until its gesture receipt lands; each attempt sends `pre`
// first (the selection keystroke: idempotent, and the mutation keys only
// act on an explicit selection) then the key itself
let phaseRestarted = false;

const pressUntil = async (
  os,
  key,
  receiptNeedle,
  { timeoutMs = 12_000, pre } = {},
) => {
  let base = countOf(os, receiptNeedle);
  const deadline = Date.now() + timeoutMs;
  const legStart = Date.now();
  let attempts = 0;
  let appRestarts = 0;
  let sessionRestarts = 0;
  for (;;) {
    // from the attempt after the first dead press, keys ride the
    // diagnostic-only sentinel channel (opt-in via E2E_PANEL_SENTINEL=1):
    // it exists to NAME a page-level state, never to carry the leg
    // the first attempts ride WM activation; from the attempt after that,
    // kicks add windowfocus + a pointer click for the widget focus race
    await os.panelFocus?.(attempts === 1);
    if (pre) os.panelKey(pre, { pre: true });
    os.panelKey(key);
    attempts += 1;
    base += 1; // this press may land; its gesture receipt is the poll
    const landed = await pollUntil(
      () => countOf(os, receiptNeedle) >= base,
      { timeoutMs: 1_500, intervalMs: 150 },
    );
    if (landed) return true;
// tier sequencing beats the press budget: keys on elapsed leg time, not
// press count — with the kick overhead each attempt costs ~2s and a 12s
// budget can expire before an attempt-count threshold is ever reached
// (PR #321's run wedged exactly there)
const elapsed = Date.now() - legStart;
const appRestarted = elapsed >= 8_000 && appRestarts < 1 && os.panelKeyRestart;
const sessionRestarted = appRestarts >= 1 && elapsed >= 25_000 && sessionRestarts < 1 && os.panelSessionRestart;
if (Date.now() >= deadline
    && appRestarts >= 1
    && (sessionRestarts >= 1 || !os.panelSessionRestart)) {
  os.pillDump?.() && console.error(`e2e: press '${key}' windows: ${os.pillDump()} (receipt '${receiptNeedle}')`);
  return false;
}
    if (appRestarted || sessionRestarted) {
      console.error(`e2e: panel keys dead after ${attempts} kicked presses; ${sessionRestarted ? 'recreating the display session' : 'restarting the app'}`);
      try {
        if (sessionRestarted) {
          sessionRestarts += 1;
          await os.panelSessionRestart();
        } else {
          appRestarts += 1;
          await os.panelKeyRestart();
        }
      } catch (e) {
        console.error(`e2e: tier recovery failed: ${e.message ?? e}`);
      }
      // the recovery takes tens of seconds: spend from a fresh budget so
      // the display spin-up does not starve the leg's own presses
      if (deadline - Date.now() < 40_000) {
        deadline += 40_000;
      }
      const rebased = countOf(os, receiptNeedle);
      // rearm the caller's absolute-count bases to the fresh log
      os.phaseCountRebase?.();
      base = rebased;
      continue;
    }
    base = countOf(os, receiptNeedle); // the press was lost; re-arm
  }
};

const storeEntries = (os) => {
  try {
    // the shared crypt envelope decrypts through the run key; a legacy
    // plaintext store passes through (scripts/e2e/store_read.js)
    const text = fs.readFileSync(os.dictationsPath(), 'utf8');
    const [entries] = decodeStoreText(text, 'dictations store');
    return Array.isArray(entries) ? entries : [];
  } catch {
    return [];
  }
};

const storeHead = (os) => {
  const entries = storeEntries(os);
  return entries[entries.length - 1] ?? null;
};

/** Seeds exactly one take through the app's own dev trigger (the real
 * chain: wav → transport upload → slot), from a wiped store. */
async function seedOneTake(os, ctx) {
  fs.rmSync(os.dictationsPath(), { force: true });
  fs.rmSync(path.join(path.dirname(os.dictationsPath()), 'dictations.json.audio'), {
    force: true,
    recursive: true,
  });
  await os.killApp();
  const wav = path.join(ctx.workDir, 'panel-fixture.wav');
  writeWav(wav);
  await os.startApp(['--dictate-dev', wav, '--dictate-delay', '2000']);
  const ok = await pollUntil(
    () => {
      const head = storeHead(os);
      return head && typeof head.text === 'string' && head.text.trim().length > 0;
    },
    { timeoutMs: 30_000, intervalMs: 300 },
  );
  return ok;
}

export async function panelBeats(ctx) {
  const { record, os } = ctx;

  // legs record absolute-count bases against the current app instance's
  // receipt log; the press recovery restarts the app inside a leg, wiping
  // that log — each base re-registers here so a recovery re-points it at
  // the fresh log and the deltas stay truthful
  let phaseCountRebase = () => {};
  os.phaseCountRebase = () => { phaseCountRebase(); };

  if (!os.waitPanelVisible || !os.panelKey) {
    record('panel-open', 'pass',
      'skipped: the adapter exposes no panel window/keyboard primitives (the beats are registered on the linux adapter; the other OSes pick them up as they grow them)');
    return 0;
  }

  // two stubs: the seed takes transcribe to SEED_TRANSCRIPT; the
  // re-transcribe leg flips settings.json to the redo server's endpoint
  // and the head must reword to REDO_TRANSCRIPT — a real change, never a
  // vacuous same-text assertion
  const seedServer = await startDictationServer({ transcript: SEED_TRANSCRIPT });
  const redoServer = await startDictationServer({ transcript: REDO_TRANSCRIPT });
  const settingsPath = os.settingsPath?.() ?? path.join(os.appDataDir(), 'settings.json');
  const writeEndpoint = (endpoint) => {
    const settings = (() => {
      try { return JSON.parse(fs.readFileSync(settingsPath, 'utf8')); } catch { return {}; }
    })();
    settings.dictation_endpoint = endpoint;
    fs.writeFileSync(settingsPath, `${JSON.stringify(settings, null, 1)}\n`);
  };
  try {
    writeEndpoint(seedServer.endpoint);

    const version = os.appVersionFromPackage();

    // leg 1 — open from the tray's show path: one seeded take, the panel
    // window mapped, and the settled render receipt entries=1 groups=1
    // discarded=hidden app=<version>
    const seeded = await seedOneTake(os, ctx);
    if (!seeded) {
      record('panel-open', 'fail', 'the seeding dev take never persisted; the panel legs cannot run honestly');
      record('panel-delete', 'fail', 'skipped: the open leg already failed the take');
      record('panel-re-transcribe', 'fail', 'skipped: the open leg already failed the take');
      record('panel-re-transcribe-expired', 'fail', 'skipped: the open leg already failed the take');
      record('panel-clear-all', 'fail', 'skipped: the open leg already failed the take');
      record('panel-show-discarded', 'fail', 'skipped: the open leg already failed the take');
      return 0;
    }
    await os.killApp();
    // the panel webview loads (and receipts) in EVERY app instance — the
    // seed run's view log already holds `panel rendered:` lines. Wipe the
    // log before the panel instance so this leg's base is zero (the log
    // is the only surface these receipts ride; stdout carries none).
    fs.rmSync(os.viewLogPath(), { force: true });
    const renderBase = countOf(os, 'panel rendered:');
    await os.startApp(['--panel-open']);
    const visible = await os.waitPanelVisible(15_000);
    const receipt = await pollUntil(() => {
      const line = appReceiptBody(os)
        .split('\n')
        .filter((l) => l.includes('panel rendered:'))
        .slice(-1)[0];
      return (
        Boolean(line) &&
        countOf(os, 'panel rendered:') > renderBase &&
        line.includes('entries=1') &&
        line.includes('groups=1') &&
        line.includes('discarded=hidden') &&
        line.includes(`app=${version}`)
      );
    }, { timeoutMs: 15_000, intervalMs: 250 });
    record('panel-open', verdict(visible && receipt), visible && receipt
      ? 'the panel mapped through the tray show path and rendered the store read (receipt names entries/groups/toggle app-version)'
      : `visible=${visible} receipt='${latestReceipt(os, 'panel rendered:').slice(0, 140)}' lastLine=${JSON.stringify(appReceiptBody(os).split('\n').filter((l) => l.includes('panel rendered:')).slice(-1)[0] ?? null).slice(0, 200)} renderBase=${renderBase} count=${countOf(os, 'panel rendered:')}`);
    if (!visible || !receipt) {
      record('panel-delete', 'fail', 'skipped: the open leg already failed the take');
      record('panel-re-transcribe', 'fail', 'skipped: the open leg already failed the take');
      record('panel-re-transcribe-expired', 'fail', 'skipped: the open leg already failed the take');
      record('panel-clear-all', 'fail', 'skipped: the open leg already failed the take');
      record('panel-show-discarded', 'fail', 'skipped: the open leg already failed the take');
      return 0;
    }

    // leg 2 — delete through the store surface: the Delete key routes the
    // delete handler; the app logs the mutation receipt, the store file
    // drains, and the tray resend seam re-syncs (the store-drain receipt)
    let drainedBase = countOf(os, 'tray resend entry: drained');
    phaseCountRebase = () => { drainedBase = countOf(os, 'tray resend entry: drained'); };
    const pressed = await pressUntil(os, 'Delete', 'panel gesture: delete', { pre: 'Down' });
    const deleted = await pollUntil(
      () => storeEntries(os).length === 0,
      { timeoutMs: 8000, intervalMs: 250 },
    );
    const traySynced = countOf(os, 'tray resend entry: drained') > drainedBase;
    const deleteReceipt = countOf(os, 'panel mutation: delete') > 0;
    record('panel-delete', verdict(pressed && deleted && traySynced && deleteReceipt), pressed && deleted && traySynced && deleteReceipt
      ? 'the item was deleted through the store surface: the mutation receipt, an emptied dictations.json, and the tray resend entry re-synced (drained)'
      : `pressed=${pressed} deleted=${deleted} traySynced=${traySynced} (receipt '${latestReceipt(os, 'panel mutation:').slice(0, 120)}', store rows ${storeEntries(os).length})`);

    // leg 3 — re-transcribe success: re-seed one take, reopen the panel
    // (fresh view log, so this leg's receipts are the only ones on file),
    // then the r key re-runs the saved wav through the transport; the
    // store head rewords to the stub's transcript with id + created_ms
    // carried
    const seededAgain = await seedOneTake(os, ctx);
    if (seededAgain) {
      const headBefore = storeHead(os);
      if (!headBefore || headBefore.text === REDO_TRANSCRIPT) {
        record('panel-re-transcribe', 'fail', `the seed leg's head already holds the redo transcript; the leg cannot assert a change (${JSON.stringify(headBefore?.text ?? null)})`);
      } else {
      writeEndpoint(redoServer.endpoint);
      await os.killApp();
      fs.rmSync(os.viewLogPath(), { force: true });
      await os.startApp(['--panel-open']);
      await os.waitPanelVisible(15_000);
      await waitPanelReadyViewLog(os);
      const pressedRedo = await pressUntil(os, 'r', 'panel gesture: re-transcribe', { timeoutMs: 30_000, pre: 'Down' });
      const redone = pressedRedo && await pollUntil(
        () => {
          const head = storeHead(os);
          return (
            head?.text === REDO_TRANSCRIPT &&
            appReceiptBody(os).split('panel re-transcribe: entry=').slice(1).some((seg) => seg.includes(' ok'))
          );
        },
        { timeoutMs: 20_000, intervalMs: 300 },
      );
      const carried =
        redone &&
        storeHead(os)?.id === headBefore?.id &&
        storeHead(os)?.created_ms === headBefore?.created_ms;
      record('panel-re-transcribe', verdict(carried), carried
        ? `the saved wav re-ran through the transport: the head reworded '${SEED_TRANSCRIPT}' to '${REDO_TRANSCRIPT}' with id/created_ms carried (ok receipt)`
        : `redone=${redone} head=${JSON.stringify(storeHead(os)?.text ?? null)}`);
      }
    } else {
      record('panel-re-transcribe', 'fail', 'the second seed take never persisted; the re-transcribe leg cannot run honestly');
    }

    // leg 4 — the toctou failure: the audio file vanishes between the
    // store's load-time existence check and the click; the refusal is a
    // visible `failed:` receipt naming the audio-file-gone case, and the
    // failure must NOT reword the entry
    const head = storeHead(os);
    if (head?.audio) {
      fs.rmSync(path.join(path.dirname(os.dictationsPath()), 'dictations.json.audio', head.audio), { force: true });
      const pressedFail = await pressUntil(os, 'r', 'panel gesture: re-transcribe', { timeoutMs: 12_000, pre: 'Down' });
      const failed = pressedFail && await pollUntil(
        () => {
          const lines = appReceiptBody(os)
            .split('\n')
            .filter((l) => l.includes('panel re-transcribe:') && l.includes('failed:'));
          return (
            lines.length > 0 &&
            lines.some((l) => l.includes('audio file is gone'))
          );
        },
        { timeoutMs: 10_000, intervalMs: 250 },
      );
      // "kept": the entry's text is still what leg 3's success wrote —
      // the failed redo changed nothing (and left the text intact)
      const kept = storeHead(os)?.text === REDO_TRANSCRIPT;
      record('panel-re-transcribe-expired', verdict(failed && kept), failed && kept
        ? 'the gone-at-click audio refused visibly (audio-file-gone receipt) and the entry kept its text — no crash, no silent retry'
        : `failed=${failed} kept=${kept} (receipts '${latestReceipt(os, 'panel re-transcribe:').slice(0, 140)}')`);
    } else {
      record('panel-re-transcribe-expired', 'fail', `no saved audio on the head to expire (head=${JSON.stringify(head?.audio ?? null)})`);
    }

    // leg 5 — clear all: the second 'a' executes the two-gesture confirm;
    // every row drains and every audio artifact goes
    const armedFirst = await pressUntil(os, 'a', 'panel gesture: clear-armed', { timeoutMs: 12_000 });
    const secondPress = await pressUntil(os, 'a', 'panel gesture: clear', { timeoutMs: 12_000 });
    const cleared = armedFirst && secondPress && await pollUntil(
      () =>
        storeEntries(os).length === 0 &&
        os.panelRect() !== null,
      { timeoutMs: 8000, intervalMs: 250 },
    );
    const audioGone = await pollUntil(() => {
      try {
        return fs.readdirSync(path.join(path.dirname(os.dictationsPath()), 'dictations.json.audio')).length === 0;
      } catch {
        return true; // no dir at all = nothing left
      }
    }, { timeoutMs: 5000, intervalMs: 200 }).catch(() => false);
    record('panel-clear-all', verdict(cleared && audioGone), cleared && audioGone
      ? 'the two-gesture clear drained every entry and every saved wav (mutation receipt + an empty store file/audio dir)'
      : `cleared=${cleared} audioGone=${audioGone} rows=${storeEntries(os).length} receipt='${latestReceipt(os, 'panel mutation:').slice(0, 120)}'`);

    // leg 6 — Show Discarded: a seeded discarded entry (flagged, with its
    // note) sits hidden behind the toggle; 's' turns it on and the render
    // receipt rewrites discarded=shown with it counted
    const store = path.join(path.dirname(os.dictationsPath()), 'dictations.json');
    const created = Date.now();
    await os.killApp();
    fs.rmSync(os.dictationsPath(), { force: true });
    fs.writeFileSync(
      store,
      JSON.stringify([
        [
          { id: 1, created_ms: created - 60_000, text: 'plain take' },
          {
            id: 2,
            created_ms: created,
            text: '',
            discarded: true,
            note: 'silent take: no audible audio above the gate',
          },
        ],
        3,
      ]),
    );
    await os.startApp(['--panel-open']);
    const toggled = await pressUntil(os, 's', 'panel gesture: show-discarded on', { timeoutMs: 12_000 });
    const shown = toggled && await pollUntil(() => {
      return appReceiptBody(os)
        .split('\n')
        .filter((l) => l.includes('panel rendered:'))
        .some((l) => l.includes('discarded=shown') && l.includes('entries=2'));
    }, { timeoutMs: 8000, intervalMs: 250 });
    record('panel-show-discarded', verdict(shown), shown
      ? 'the toggle raised the discarded row: the render receipt flipped to discarded=shown with both entries counted (the flagged one shows its note as the reason)'
      : `shown=${shown} receipt='${latestReceipt(os, 'panel rendered:').slice(0, 140)}'`);
  } finally {
    await seedServer.stop();
    await redoServer.stop();
  }
  return 0;
}
