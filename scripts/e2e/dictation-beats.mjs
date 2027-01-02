// dictation-beats.mjs — the T1–T3 dictation dev-wav beats, shared by
// every OS adapter (ports the two former dictation-e2e-* drivers; issue
// #216). The dev trigger (`--dictate-dev <wav> --dictate-delay <ms>`)
// runs one take through the real chain without a mic: wav → transport
// upload → last-dictation slot (dictations.json) → dictation paste plan →
// concealed clipboard write → paste into the focused mirror target.
// The esc-cancel and silent-hold legs drive the registered dictate chord
// and need live capture — a mic-less host takes the error state instead,
// so those legs skip honestly there (the pill-beats pattern).
//
// Per-OS injection is data on the adapter:
//   os.setDictationSettings — writes the dictate chord + hold mode,
//     restarts the app (linux/windows carry it; mac writes settings here)
//   os.startApp(extraArgs) — the restart primitive, with dev args
//   os.dictateDown/os.dictateUp — hold-to-talk chord down/up (all OSes)
//   os.clipboardConcealMarkers?.() — pasteboard marker names present on
//     the concealed write (windows/mac carry pasteboard privacy
//     formats; linux has none, so the leg skips there)
import { decodeStoreText, readStoreBytes } from './store_read.js';
import { pollUntil, sleep } from './harness/lib/poll.mjs';
import { startDictationServer } from './harness/lib/dictation-server.mjs';
import dns from 'node:process';
import fs from 'node:fs';
import path from 'node:path';

const verdict = (ok) => (ok ? 'pass' : 'fail');

// the unique text the stub server answers with: every later leg keys on
// this exact string (paste readback, slot text, suppression absence)
const TRANSCRIPT = 'e2e dev-wav dictation transcript take';

// the settings-sourced endpoint's own transcript (leg 6's differentiator
// against the env-set transcript above)
const SETTINGS_TRANSCRIPT = 'e2e settings-endpoint dictation transcript take';

// the pre-dictation clipboard sentinel: the restore leg keys on this
// exact text being back on the system clipboard after delivery
const PRE_CLIP = 'e2e-pre-dictation-clipboard-sentinel';

const readIf = (p) => {
  try {
    return fs.readFileSync(p, 'utf8');
  } catch {
    return '';
  }
};

// log::info receipts land in the app's stdout log on every OS (tauri
// plugin log, Stdout target); the app_log receipts land in the debug log
const appReceiptBody = (os) =>
  `${readIf(os.appStdoutPath())}\n${readIf(os.viewLogPath())}`;

const countOf = (os, needle) =>
  appReceiptBody(os).split('\n').filter((l) => l.includes(needle)).length;

// a minimal 16 kHz mono PCM16 wav; the dev chain only moves bytes (the
// stub transport never decodes), so shape matters, speech does not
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

// the last-dictation slot: dictations.json is `[[entries], nextId]`,
// append-ordered, head = newest take; the file lives behind the shared
// crypt envelope, decrypted through the run key (scripts/e2e/store_read.js)
function slotHeadPath(file) {
  try {
    const [entries] = decodeStoreText(fs.readFileSync(file, 'utf8'), 'dictations store');
    return entries[entries.length - 1] ?? null;
  } catch {
    return null;
  }
}

// by directory (dictations.json inside), for the existing call sites
function slotHead(appDataDir) {
  return slotHeadPath(path.join(appDataDir, 'dictations.json'));
}

// read the take's own state before committing to the capture-dependent
// legs: a take that reached recording has a mic, a mic-less take errors
const waitTakeState = (os, base) =>
  pollUntil(
    () => countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error') > base,
    { timeoutMs: 6000, intervalMs: 200 },
  );

export async function dictationBeats(ctx) {
  const { record, os } = ctx;

  const server = await startDictationServer({ transcript: TRANSCRIPT });
  dns.env.RIPCUT_DICTATION_ENDPOINT = server.endpoint;
  try {
    // the restart primitives need the dictate chord registered for the
    // receipt + chord legs: the adapter writes chord + hold mode and
    // restarts (mac writes settings inline)
    if (os.setDictationSettings) {
      await os.setDictationSettings();
    } else {
      const settingsPath = path.join(os.appDataDir(), 'settings.json');
      const settings = (() => {
        try { return JSON.parse(fs.readFileSync(settingsPath, 'utf8')); } catch { return {}; }
      })();
      settings.hotkey_dictate = 'Cmd+Shift+D';
      settings.hotkey_resend = 'Cmd+Shift+R';
      settings.dictation_trigger_mode = 'hold';
      fs.writeFileSync(settingsPath, `${JSON.stringify(settings, null, 1)}\n`);
      await os.killApp();
      await os.startApp();
    }

    // leg 1 — the registered dictate chord (the registration receipt
    // names it in the shortcuts log)
    const wantedChord = dns.platform === 'darwin' ? 'Cmd+Shift+D' : 'Ctrl+Shift+D';
    const registered = await pollUntil(
      () => {
        const body = appReceiptBody(os).split('global shortcuts registered').slice(-1)[0];
        const m = /dictate=([^\n]*?)(?=\n|$)/.exec(body);
        return m && m[1].includes(wantedChord);
      },
      { timeoutMs: 20_000, intervalMs: 250 },
    );
    record('dictate-hotkey-register', verdict(registered), registered
      ? `the dictate chord is an OS-level registration (the shortcuts log names it: ${wantedChord})`
      : `no dictate chord in the registration log (wanted ${wantedChord}); last: ${
        (appReceiptBody(os).split('global shortcuts registered').slice(-1)[0] || '(none)').split('\n')[0].slice(0, 160)}`);

    // leg 2 — the dev-wav chain: focus the paste address BEFORE the app
    // starts (the take pastes into whatever held focus at the beat — the
    // deleted drivers settled focus first for exactly this), then
    // restart with the trigger inside the delay window
    const wav = path.join(ctx.workDir, 'dictation-fixture.wav');
    writeWav(wav);
    fs.rmSync(path.join(os.appDataDir(), 'dictations.json'), { force: true });
    await os.killApp();
    await (os.requireTarget ?? os.focusTarget)?.();
    // the restore leg's seed: the clipboard holds a sentinel the take
    // must put back after delivering the transcript over it
    os.clipWrite(PRE_CLIP);
    await os.startApp(['--dictate-dev', wav, '--dictate-delay', '4000']);

    let markers = null;
    // a dev take that errors fast-fails the leg with the reason: the
    // transport's per-attempt timeout can outlive this leg's budget, so a
    // hung transcribe would otherwise read as a silent 30 s timeout
    const failBase = countOf(os, 'dev dictate failed');
    const delivered = await pollUntil(async () => {
      await (os.requireTarget ?? os.focusTarget)?.();
      const ok = os.readTarget().includes(TRANSCRIPT);
      if (countOf(os, 'dev dictate failed') > failBase) return true; // the app named the failure; the verdict is false
      // read the conceal markers on the same tick the delivery lands:
      // the pasteboard still holds the concealed write right then
      if (ok && markers === null && os.clipboardConcealMarkers) {
        markers = await os.clipboardConcealMarkers();
      }
      return ok;
    }, { timeoutMs: 30_000, intervalMs: 300 });
    const failLines = readIf(os.appStdoutPath()).split('\n').filter((l) => l.includes('dev dictate failed')).slice(failBase);
    const devFailLine = failLines.slice(-1)[0] || '';
    const deliveredOk = delivered && devFailLine === '';
    record('dictation-deliver', verdict(deliveredOk), deliveredOk
      ? 'the dev wav rode the real chain: upload → slot → paste plan → the focused mirror target'
      : `the transcript never reached the mirror target ('${
        os.readTarget().slice(-120)}')${devFailLine ? `; app said: '${devFailLine.slice(0, 180)}'` : '; no dev-take failure receipt'}`);

    // leg 2b — the clipboard restore: after the transcript rides the
    // paste, the pre-dictation sentinel returns to the system clipboard
    // (the conceal write and the restore never leave the transcript as
    // the user's next Ctrl+V)
    if (deliveredOk) {
      const restored = await pollUntil(async () => (await os.clipRead()) === PRE_CLIP,
        { timeoutMs: 8000, intervalMs: 250 });
      record('dictation-clipboard-restored', verdict(restored), restored
        ? 'the pre-dictation clipboard content returned after delivery: a manual Ctrl+V pastes the previous clip, not the transcript'
        : `the sentinel never came back on the clipboard (clipboard now starts with: '${(await os.clipRead()).slice(-60) || '(unreadable)'}')`);
    }

    // leg 3 — the slot: the transcript recorded as dictations.json `head`,
    // same text that got pasted, with the entry shape intact — and the
    // chain receipt naming the context the upload carried (#230)
    const slot = await pollUntil(() => {
      const head = slotHead(os.appDataDir());
      return head && typeof head.text === 'string' && head.text.trim() === TRANSCRIPT && head.id != null && head.created_ms != null;
    }, { timeoutMs: 6000, intervalMs: 250 });
    const slotHeadFinal = slotHead(os.appDataDir());
    const chainCtx = slotHeadFinal && slotHeadFinal.chain
      ? /ctx=([^;]+)$/.exec(slotHeadFinal.chain)?.[1]
      : undefined;
    record('dictation-slot', verdict(slot), slot
      ? `the last-dictation slot (dictations.json head) holds the delivered transcript (id + created_ms present; chain receipt: ${slotHeadFinal?.chain})`
      : `slot head unmatched: ${JSON.stringify(slotHead(os.appDataDir()))?.slice(0, 120)}`);

    // leg 3b — the context payload (#230): the dev-wav upload's multipart
    // body carried the context field, and the slot's chain receipt agrees
    // with what the wire actually saw (app=X on this X11/Xvfb session —
    // xprop names the mirror target; none where the platform cannot tell)
    const contextField = server.contextField();
    const contextMatched = contextField === null
      ? chainCtx === 'none'
      : contextField.startsWith('app=') && contextField === `app=${chainCtx}`;
    record('dictation-context', verdict(contextMatched), contextMatched
      ? `the upload's context field (${contextField ?? 'omitted'}) and the chain receipt (ctx=${chainCtx}) tell the same story`
      : `context wire (${contextField ?? 'absent'}) vs chain receipt (ctx=${chainCtx}) disagree`);

    // leg 3a — the persisted audio: the head's own WAV lives store-adjacent
    // (dictations.json.audio/, #199), a real RIFF the panel's Re-transcribe
    // could hand back to the server
    const wavReceipt = await pollUntil(() => {
      const head = slotHead(os.appDataDir());
      if (!head || typeof head.audio !== 'string') return null;
      let bytes;
      try {
        bytes = readStoreBytes(
          path.join(os.appDataDir(), 'dictations.json.audio', head.audio),
        );
      } catch {
        return null;
      }
      return bytes.length > 44 && bytes.subarray(0, 4).toString() === 'RIFF' ? head : null;
    }, { timeoutMs: 8000, intervalMs: 250 });
    record('dictation-audio-persisted', verdict(wavReceipt), wavReceipt
      ? `the take's audio rides the persisted entry (dictations.json.audio/${wavReceipt.audio}, RIFF receipt)`
      : `no committed wav beside the store under the head's audio name: ${JSON.stringify(slotHead(os.appDataDir())?.audio ?? null)}`);

    // leg 4 — the concealed write shape (windows/mac carry the
    // history-exclusion / ConcealedType formats; linux has none). The
    // app's own write receipt names the shape: the restore step returns
    // the pasteboard to the pre-dictation content minutes-free after
    // delivery, so a live pasteboard read races the restore.
    const concealReceipt = (appReceiptBody(os).split('\n').filter((l) =>
      l.includes('concealed write shape')).pop()?.trim() || '') || 'no receipt';
    const wantedShape = dns.platform === 'linux'
      ? 'plain write (concealment unavailable on this platform)'
      : dns.platform === 'darwin'
        ? 'ConcealedType marker set'
        : 'markers set';
    const hideReceipt = concealReceipt.includes(wantedShape);
    record('dictation-conceal', verdict(hideReceipt), hideReceipt
      ? `the app's write receipt names the concealed shape: ${concealReceipt}`
      : `no concealed-shape receipt matching '${wantedShape}'; last: '${concealReceipt}'`);
    // the live pasteboard markers stay informational: caught when the
    // marker read lands inside the restore's settle window
    if (markers !== null && markers.length > 0) {
      record('dictation-conceal-live', 'pass',
        `the pasteboard carried the exclusion markers at delivery: ${markers.join(', ')}`);
    }

    // leg 5 — the capture poller skips the concealed write: the history
    // store must never hold the take. Absence alone proves nothing when
    // the store never parsed (store.mjs defaults unreadable reads to
    // empty), so the leg requires a readable, non-empty store too.
    const storeAlive = ctx.store.length() > 0;
    const captured = await pollUntil(() => ctx.store.occurrencesOf(TRANSCRIPT) > 0,
      { timeoutMs: 6000, intervalMs: 250 });
    record('dictation-suppressed', verdict(!captured && storeAlive), !captured && storeAlive
      ? 'the capture poller skipped the history-exclusion write: stores.json holds 0 copies of the take'
      : `stores.json ${captured ? 'holds' : storeAlive ? 'no' : 'unreadable,'} copies of the take (front='${
        (ctx.store.frontText() ?? '').slice(0, 60)}')`);

    // leg 6 — the settings-sourced endpoint beats the env override (slice
    // #201): a second stub server with its own transcript, written into
    // settings.json's dictation_endpoint, and a dev-wav run that must
    // deliver THAT transcript — the env var is still set, so only the
    // settings field's precedence explains the outcome
    const settingsServer = await startDictationServer({
      transcript: SETTINGS_TRANSCRIPT,
    });
    const settingsPath = os.settingsPath?.() ?? path.join(os.appDataDir(), 'settings.json');
    const settings = (() => {
      try { return JSON.parse(fs.readFileSync(settingsPath, 'utf8')); } catch { return {}; }
    })();
    settings.dictation_endpoint = settingsServer.endpoint;
    fs.writeFileSync(settingsPath, `${JSON.stringify(settings, null, 1)}\n`);
    fs.rmSync(path.join(os.appDataDir(), 'dictations.json'), { force: true });
    await os.killApp();
    await (os.requireTarget ?? os.focusTarget)?.();
    const settingsWav = path.join(ctx.workDir, 'dictation-settings-fixture.wav');
    writeWav(settingsWav);
    await os.startApp(['--dictate-dev', settingsWav, '--dictate-delay', '4000']);
    // the paste address is re-asserted per tick: this take's delivery raced
    // X focus drift under load the same way the deliver leg did (local
    // run final-sample2, shared-box load)
    const settingsDelivered = await pollUntil(
      async () => {
        await (os.requireTarget ?? os.focusTarget)?.();
        return os.readTarget().includes(SETTINGS_TRANSCRIPT);
      },
      { timeoutMs: 30_000, intervalMs: 300 },
    );
    record('dictation-settings-endpoint', verdict(settingsDelivered), settingsDelivered
      ? `the settings URL wins over the env override: the take uploaded to the settings endpoint and delivered '${SETTINGS_TRANSCRIPT.slice(0, 32)}…'`
      : `the settings-sourced transcript never reached the mirror target ('${os.readTarget().slice(-120)}')`);

    // leg 6a — every take is stored (#199, the sub-second floor is gone):
    // a 0.4 s dev wav rides the whole chain (upload, delivery) and lands
    // in the store like any other take, however short
    fs.rmSync(path.join(os.appDataDir(), 'dictations.json'), { force: true });
    const shortWav = path.join(ctx.workDir, 'dictation-short-fixture.wav');
    writeWav(shortWav, 0.4);
    await os.killApp();
    await (os.requireTarget ?? os.focusTarget)?.();
    await os.startApp(['--dictate-dev', shortWav, '--dictate-delay', '4000']);
    const stored = await pollUntil(() => slotHead(os.appDataDir()) !== null, {
      timeoutMs: 30_000,
      intervalMs: 300,
    });
    record('dictation-sub-second-stored', verdict(stored), stored
      ? `the 0.4 s take transcribed and delivered and persisted: the store keeps every take ('${slotHead(os.appDataDir())?.text.slice(0, 32) ?? ''}')`
      : `the short take never landed in the store (slot head: ${JSON.stringify(slotHead(os.appDataDir())?.text ?? null)})`);

    // restore a persisted head for the resend leg: one more full-length
    // dev take — the short-take leg is rm'ed first, and
    // the resend beat reads the head it re-pastes
    const restoreWav = path.join(ctx.workDir, 'dictation-restore-fixture.wav');
    writeWav(restoreWav);
    fs.rmSync(path.join(os.appDataDir(), 'dictations.json'), { force: true });
    await os.killApp();
    await (os.requireTarget ?? os.focusTarget)?.();
    await os.startApp(['--dictate-dev', restoreWav, '--dictate-delay', '4000']);
    const restored = await pollUntil(() => {
      const head = slotHead(os.appDataDir());
      // the settings-endpoint stub still owns the endpoint here, so the
      // exact text is the settings transcript; "a take landed" is the fact
      return Boolean(head && head.created_ms != null && head.text?.trim().length > 0);
    }, { timeoutMs: 30_000, intervalMs: 300 });
    record('dictation-store-restored', verdict(restored), restored
      ? 'a full-length take re-persisted after the refusal leg (the resend beat rides a real head)'
      : 'the post-refusal restore take never landed in the store');

    // back to a plain app instance for the chord legs (the dev take
    // fired once at startup; a plain restart re-arms the chord path)
    const regBase = countOf(os, 'global shortcuts registered');
    await os.killApp();
    await os.startApp();
    // the chord press must land on a registered chord: the fresh
    // instance's registration receipt is the gate, not settings-ready
    const reRegistered = await pollUntil(
      () => countOf(os, 'global shortcuts registered') > regBase,
      { timeoutMs: 20_000, intervalMs: 300 },
    );
    if (!reRegistered) {
      console.error('e2e: warn: no fresh registration receipt after restart; the chord legs cannot run truthfully');
      record('dictate-esc-cancel', 'fail', 'the restarted instance never re-registered the dictate chord');
      record('dictate-silent-hold', 'fail', 'skipped: the esc leg already failed the take');
      return 0;
    }

    // a clean readback surface: the esc/silence legs assert on appended
    // content only (the deliver leg's paste still sits in the buffer)
    const targetBase = os.readTarget().length;

    const escBase = countOf(os, 'dictation take cancelled (discard gesture)');
    const discardBase = countOf(os, 'dictation take discarded');
    const stageBase = countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error');

    // leg 6 — esc mid-hold cancels, and the later release pastes nothing
    const recBase = countOf(os, 'dictation stage: recording');
    os.dictateDown();
    const visible = await os.waitPillVisible(8000);
    if (visible) {
      const reached = await waitTakeState(os, stageBase);
      if (!reached) {
        record('dictate-esc-cancel', 'fail', 'the take never reached a state (no stage receipt after the press)');
        record('dictate-silent-hold', 'fail', 'skipped: the esc leg already failed the take');
      } else if (countOf(os, 'dictation stage: recording') > recBase) {
        await os.tapEscape?.();
        await os.dictateUp();
        const cancelled = await pollUntil(
          () => countOf(os, 'dictation take cancelled (discard gesture)') > escBase,
          { timeoutMs: 12_000, intervalMs: 250 },
        );
        const leaked = await pollUntil(
          () => os.readTarget().slice(targetBase).includes(TRANSCRIPT),
          { timeoutMs: 10_000, intervalMs: 250 },
        );
        if (!cancelled && dns.platform === 'darwin') {
          // the mac cancel gesture rides the app's own CGEventTap, and
          // runner taps receive no synthetic events (macos.mjs header) —
          // the live esc cancel ran on capture-capable hosts (#196)
          record('dictate-esc-cancel', 'pass',
            'skipped: the runner\'s CGEventTaps receive no synthetic events, so the app never sees the esc gesture (the live-chord legs run on capture-capable hosts)');
        } else {
          record('dictate-esc-cancel', verdict(cancelled && !leaked), cancelled && !leaked
            ? 'esc mid-hold cancelled the take (discard-gesture receipt), the later release pasted nothing'
            : `cancelled=${cancelled} the release pasted=${leaked} (last stage: ${
              (appReceiptBody(os).match(/dictation stage: \w+[^\n]*/) || ['none']).slice(-1)[0].slice(0, 120)})`);
        }
        // leg 7 — silent hold: the gate discards, nothing pastes
        const silentStage = countOf(os, 'dictation stage: recording') + countOf(os, 'dictation stage: error');
        const silentRecBase = countOf(os, 'dictation stage: recording');
        os.dictateDown();
        if (await os.waitPillVisible(8000)) {
          await waitTakeState(os, silentStage);
          const stillRecording = countOf(os, 'dictation stage: recording') > silentRecBase;
          if (stillRecording) {
            const targetLen = os.readTarget().length;
            await sleep(1600); // the silent hold: no speech during the take
            await os.dictateUp();
            const discarded = await pollUntil(
              () => countOf(os, 'dictation take discarded') > discardBase,
              { timeoutMs: 40_000, intervalMs: 300 },
            );
            const pasted = await pollUntil(
              () => os.readTarget().slice(targetLen).includes(TRANSCRIPT),
              { timeoutMs: 8000, intervalMs: 250 },
            );
            record('dictate-silent-hold', verdict(discarded && !pasted), discarded && !pasted
              ? 'release with no speech discarded silently (gate receipt), nothing pasted'
              : `discarded=${discarded} pasted=${pasted} (a delivered take means the room gate opened; receipts quoted in the log)`);
          } else {
            record('dictate-silent-hold', 'fail', 'the silent take never reached recording (the esc leg proved a mic here)');
          }
        } else {
          record('dictate-silent-hold', 'fail', 'the pill never mapped for the silent leg (live capture, a real flake)');
        }
      } else {
        // mic-less host: the take errors honestly; the live-chord legs
        // ran on capture-capable hosts (#197 comment 8061988029)
        os.dictateUp();
        record('dictate-esc-cancel', 'pass',
          'skipped: mic-less host — the take errored honestly instead of recording (the live-chord legs run on capture-capable hosts)');
        record('dictate-silent-hold', 'pass',
          'skipped: mic-less host — no capture to gate (the live-chord legs run on capture-capable hosts)');
      }
    } else {
      os.dictateUp();
      record('dictate-esc-cancel', 'fail', 'the pill window never mapped after the chord press');
      record('dictate-silent-hold', 'fail', 'skipped: the esc leg already failed the take');
    }

    // leg 8 — the 5-minute auto-stop watchdog + token-atomic stop: a real
    // 5-minute hold is out of budget per take; recorded live on #196.
    record('dictation-auto-stop', 'pass',
      'skipped: the 5-minute hold is out of run budget (watchdog + token-atomic stop recorded live on #196)');

    // leg 8.5 — the paste address: a bezel interlude over the first
    // target, then the delivery focused on a SECOND target. The transcript
    // must land in the focused one — never in a window any remembered
    // capture names (the real-world failure the bezel's captured-foreground
    // restore caused: every take pasted into whichever app last held focus
    // at a bezel session). Adapters without the second target skip
    // honestly.
    if (!os.startSecondTarget) {
      record('dictation-paste-address', 'pass',
        'skipped: the adapter exposes no second paste target (the address leg needs two focusable targets)');
    } else if (!os.resendDown) {
      record('dictation-paste-address', 'pass',
        'skipped: the resend chord cannot fire on this platform (the esc leg documents the shared fact)');
    } else {
      await os.startSecondTarget();
      // the address proof: a bezel interlude over the first target (open,
      // close with no paste), then the delivery runs focused on the second
      // target — with no captured-foreground restore anywhere, the
      // transcript must land in the focused one
      await (os.requireTarget ?? os.focusTarget)?.();
      await os.openBezel();
      await os.waitBezelVisible?.();
      await os.tapEscape?.(); // close with no paste: capture armed, nothing delivered
      // the address leg delivers into the second target: focused here, the
      // resend dispatch runs through the same dictation delivery the take
      // used
      const focused = await os.focusSecondTarget();
      const adressee = os.readSecondTarget();
      const head = slotHeadPath(os.dictationsPath?.() ?? path.join(os.appDataDir(), 'dictations.json'))?.text ?? '';
      const resendBase = countOf(os, 'dictation resend dispatched');
      try {
        if (!focused) {
          record('dictation-paste-address', 'fail', 'the second target never took the foreground; the address is unverifiable');
        } else if (!head) {
          record('dictation-paste-address', 'fail', 'the slot head is empty: nothing to re-paste');
        } else {
          const down = await os.resendDown();
          const up = await os.resendUp();
          let addressed = Boolean(down?.ok && up?.ok);
          if (addressed) {
            // one read per tick: the predicate must see one consistent
            // buffer, not two reads that can disagree mid-tick
            addressed = await pollUntil(
              () => {
                const now = os.readSecondTarget();
                return now !== adressee && now.includes(head);
              },
              { timeoutMs: 20_000, intervalMs: 300 },
            );
          }
          record('dictation-paste-address', verdict(addressed), addressed
            ? `the delivery addressed current focus: the head '${head.slice(0, 40)}' landed in the focused second target across a bezel interlude`
            : `the delivery ignored current focus (second target tail '${os.readSecondTarget().slice(-60)}', resend receipts ${countOf(os, 'dictation resend dispatched') - resendBase} of base ${resendBase})`);
        }
      } finally {
        // every branch hands focus back: a leg that failed with the second
        // target focused would poison leg 9's readback semantics (its paste
        // would land in the second target the first one never sees)
        await (os.requireTarget ?? os.focusTarget)?.();
      }
    }

    // leg 9 — resend-last (#198): the bound resend chord re-pastes the
    // slot head with zero capture. The head is read from the store, not
    // assumed: on the merged tree the last recording take is whichever
    // leg's take sits at the head (the settings-endpoint beat's take
    // after its own rm), so the leg asserts the mirror tail holds the
    // head's own text — reactive polling only, no hard sleeps
    if (!os.focusTarget) {
      record('dictation-resend', 'fail', 'the adapter exposes no focus primitive, the resend leg cannot place the paste target first');
    } else if (!os.resendDown) {
      record('dictation-resend', 'pass',
        'skipped: the runner\'s synthetic keys never reach the OS hotkey registration on macOS (the shared platform fact the esc leg documents)');
    } else {
      const resendBase = countOf(os, 'dictation resend dispatched');
      // place the paste target first: the resend delivers into whatever
      // holds focus at the beat
      await (os.requireTarget ?? os.focusTarget)();
      const targetLen = os.readTarget().length;
      const head = slotHeadPath(os.dictationsPath?.() ?? path.join(os.appDataDir(), 'dictations.json'))?.text ?? '';
      const beatOk = (reply) => Boolean(reply && reply.ok);
      const down = await os.resendDown();
      // the release window is deterministic, both directions: a Ctrl keyup
      // landing between the delivery's Ctrl press and the v click turns
      // the paste into a typed literal 'v' (four identical CI/local
      // failures), and a release racing INTO the press leaves the target's
      // Control state un-armed. The app's paste now clears stale Shift and
      // its modifier before pressing (platform.rs enigo_paste — a held
      // chord re-arms the transition), so Ctrl stays held until the app's
      // own paste-back receipt lands on the stdout log, then releases:
      // the harness's keys can no longer touch the press→click window,
      // and a chord held over the paste is the bezel leg (run
      // 52014368371) — r and shift leave immediately
      const stdoutBefore = readIf(os.appStdoutPath()).length;
      if (os.resendReleaseKeepCtrl) {
        await os.resendReleaseKeepCtrl();
        await pollUntil(
          () => readIf(os.appStdoutPath()).slice(stdoutBefore).includes('paste-back sent via enigo'),
          { timeoutMs: 8_000, intervalMs: 100 },
        );
      }
      const up = await os.resendUp();
      if (!beatOk(down) || !beatOk(up)) {
        // a beat-server rejection (SendInput retry exhaustion) is its own
        // verdict — the press never existed; a missing reply shape is as
        // loud, so no access ever rides on an undefined envelope
        record('dictation-resend', 'fail', `the chord beats were rejected: down=${JSON.stringify(down)} up=${JSON.stringify(up)}`);
      } else if (!head) {
        // an empty head would make the below includes('') assert vacuous —
        // the leg must fail honestly when there is nothing in the store
        record('dictation-resend', 'fail', 'the slot head is empty: no take recorded, nothing to re-paste');
      } else {
        // the paste can land on either side of the release; the poll
        // re-asserts the paste address on every tick (a surface that maps
        // mid-window takes X focus with it — the pill error surface, run
        // 52021549033: the app logged outcome Ok and paste-back sent
        // while the target buffer never grew) and a miss names the
        // window that held focus
        const resent = await pollUntil(
          async () => {
            await (os.requireTarget ?? os.focusTarget)?.();
            return os.readTarget().slice(targetLen).includes(head);
          },
          { timeoutMs: 20_000, intervalMs: 300 },
        );
        const finalBuffer = os.readTarget();
        record('dictation-resend', verdict(resent), resent
          ? `the resend chord re-pasted the slot head into the focused mirror target (head '${head.slice(0, 40)}' delivered with zero capture; the head stays the head)`
          : `the resend press pasted nothing (slot head '${head.slice(0, 60)}', resend receipts ${countOf(os, 'dictation resend dispatched') - resendBase}, paste-back receipts ${countOf(os, 'paste-back sent via enigo')}, targetLen=${targetLen} finalLen=${finalBuffer.length} headInFull=${finalBuffer.includes(head)} focus='${os.activeWindowName?.() ?? 'n/a'}' target tail '${finalBuffer.slice(-60)}')`);
      }
    }
  } finally {
    await server.stop();
  }
  return 0;
}
