// linux-scenarios.mjs — the Linux flow scenarios, ported beat-for-beat
// from the former e2e-linux.sh: chord release IS the paste on the stream
// model, walk/digit beats ride the held chord, query keys land in the
// focused mirror as scratch (readbacks are endsWith, the clipboard stays
// exact). The shared core scenarios (capture, uiRenders, dedupeCap,
// image, duplicate) come from scenarios.mjs.
import { pollUntil, sleep } from '../lib/poll.mjs';
import { makeMinimalRedPng } from '../lib/red-png.mjs';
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
  await (await import('../../panel-beats.mjs')).panelBeats(ctx);
  return 0;
}
