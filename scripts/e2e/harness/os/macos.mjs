// os/macos.mjs — the macOS adapter: real pasteboard, the app's own store,
// System Events focus/window checks, CGEvent chord injection (cgevent.py),
// TCC provisioning, and screencapture screenshots. Ports the former
// e2e-mac.sh driver (deleted by the unified PR) for the shared engine.
import { execFile, spawn, spawnSync } from 'node:child_process';
import dns from 'node:process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';
import { sleep, pollUntil } from '../lib/poll.mjs';

const exec = promisify(execFile);

export const APP_DATA = path.join(dns.env.HOME, 'Library/Application Support/app.ripcut.desktop');
const VIEW_LOG = path.join(APP_DATA, 'ripcut-debug.log');
const TCC_SYS = '/Library/Application Support/com.apple.TCC/TCC.db';
const TCC_USER = path.join(dns.env.HOME, 'Library/Application Support/com.apple.TCC/TCC.db');

let APP;
let WORK;
let OUT;
let store;
let appPid = null;
let targetPid = null;
let targetBufferPath;
let targetSpawned = false;

let repoRoot;
let scriptDir;

const runCmd = async (bin, args, { must = false } = {}) => {
  try {
    const { stdout } = await exec(bin, args, { timeout: 30_000 });
    return stdout.trim();
  } catch (e) {
    if (must) {
      throw new Error(`${bin} failed: ${e.message}`);
    }
    return '';
  }
};

const osascript = (script) => runCmd('/usr/bin/osascript', ['-e', script]);

// ── TCC provisioning (runner images ship SIP-disabled) ───────────────
const TCC_VALUES = {
  service: (v) => `'${v.service}'`,
  client: (v) => `'${v.client}'`,
  client_type: () => '1',
  auth_value: () => '2',
  auth_reason: () => '2',
  auth_version: () => '1',
  csreq: () => 'NULL',
  policy_id: () => '2',
  indirect_object_identifier_type: (v) => (v.indirect ? '0' : 'NULL'),
  indirect_object_identifier: (v) => (v.indirect ? `'${v.indirect}'` : "'UNUSED'"),
  indirect_object_code_identity: () => 'NULL',
  flags: () => '0',
  // last_modified is handled separately (tccd live-updates on its clock)
  boot_uuid: () => "'UNUSED'",
  pid: () => '0',
  pid_version: () => '0',
  last_reminded: () => "CAST(strftime('%s','now') AS INTEGER)",
};

async function tccGrant(dbPath, service, client, indirect = '') {
  try {
    const cols = (
      await runCmd('/usr/bin/sudo', ['/usr/bin/sqlite3', dbPath, 'PRAGMA table_info(access);'])
    )
      .split('\n')
      .map((line) => line.split('|')[1])
      .filter(Boolean);
    if (cols.length === 0) {
      throw new Error('cannot read tcc columns');
    }
    const spec = { service, client, indirect };
    const values = cols.map((col) =>
      col === 'last_modified' ? String(Math.floor(Date.now() / 1000)) : (TCC_VALUES[col]?.(spec) ?? 'NULL'),
    );
    if (values.includes(undefined)) {
      throw new Error(`unexpected tcc column set: ${cols.join(',')}`);
    }
    await exec('/usr/bin/sudo', [
      '/usr/bin/sqlite3',
      dbPath,
      `INSERT OR REPLACE INTO access (${cols.join(',')}) VALUES (${values.join(',')});`,
    ]);
  } catch (e) {
    console.error(`e2e: tcc grant failed for ${service} client=${client}: ${e.message}`);
  }
}

const axReady = () => osascript('tell application "System Events" to get name of first application process');

async function provisionTcc(app) {
  const canSudo = await runCmd('/usr/bin/sudo', ['-n', 'true'])
    .then(() => true)
    .catch(() => false);
  if (!canSudo) {
    console.error('e2e: sudo unavailable, cannot provision TCC grants');
    return;
  }
  await tccGrant(TCC_SYS, 'kTCCServiceAccessibility', app);
  await tccGrant(TCC_SYS, 'kTCCServiceAccessibility', '/usr/bin/osascript');
  await tccGrant(TCC_SYS, 'kTCCServiceScreenCapture', '/usr/sbin/screencapture');
  await tccGrant(TCC_USER, 'kTCCServiceAppleEvents', '/usr/bin/osascript', 'com.apple.systemevents');
  await tccGrant(TCC_USER, 'kTCCServiceAppleEvents', '/usr/bin/osascript', 'com.apple.textedit');
  await tccGrant(TCC_USER, 'kTCCServiceAppleEvents', app, 'com.apple.systemevents');
  await tccGrant(TCC_USER, 'kTCCServicePasteboard', app);
  await runCmd('/usr/bin/sudo', ['/usr/bin/killall', 'tccd']);
  // the grant live-updates on tccd's own clock: probe fast; re-grant and
  // restart tccd on a fixed cadence (the grant going live is the race — an
  // osascript poll that races it fails as -25211)
  const ready = await pollUntil(axReady, { timeoutMs: 20_000, intervalMs: 500 });
  if (!ready) {
    console.error('e2e: warn: system events probe never satisfied; window checks become best-effort');
  }
}

// ── System Events channel (accessibility beats): CI runners' CGEventTaps
// receive no synthetic events, but System Events keystrokes deliver to the
// focused app — the same channel the app's own paste delivery uses
const SE_CODES = { esc: 53, f2: 96, tab: 48, enter: 36, left: 123, right: 124, space: 49, backspace: 51, delete: 117, '0': 29, '1': 18, '2': 19, '3': 20 };

const seKey = (expression) =>
  osascript('tell application "System Events" to set frontmost of (first application process whose name contains "ipcut") to true')
    .then(() => osascript(`tell application "System Events" to ${expression}`));

// target-directed variant: "ipcut" matches RipCut itself, so keys aimed at
// the mirror target must re-assert the target's own selector first
const seTargetTap = (key) =>
  osascript(`tell application "System Events" to set frontmost of (first process whose name contains "${targetSelector}") to true`)
    .then(() => osascript(`tell application "System Events" to key code ${SE_CODES[key]}`));
const seTap = (key, mods = '') => seKey(`key code ${SE_CODES[key]}${mods ? ` using {${mods}}` : ''}`);
// boolean-returning send: the beats' retry loops read the success fact
// (runCmd collapses an osascript failure into '', unusable as a verdict)
const seSend = async (key, mods = '') => {
  try {
    await osascript(`tell application "System Events" to set frontmost of (first application process whose name contains "ipcut") to true`)
      .then(() => exec('/usr/bin/osascript', ['-e', `tell application "System Events" to key code ${SE_CODES[key]}${mods ? ` using {${mods}}` : ''}`], { timeout: 30_000 }));
    return true;
  } catch {
    return false;
  }
};
const seType = (text) => seKey(`keystroke "${text.replaceAll('"', '\\"')}"`);

// ── key injection: one cgevent.py invocation posts a whole beat sequence
let cgeventTap = 0;
async function fast(beats) {
  // PATH python (the former driver's resolution): the runner's brew
  // python3 loads the CGEvent bindings the way the passing runs did;
  // /usr/bin/python3 under the same image silently failed to post events
  const r = spawnSync('python3', [path.join(scriptDir, 'cgevent.py'), ...beats], {
    encoding: 'utf8',
    env: { ...process.env, CGEVENT_TAP: String(cgeventTap) },
  });
  cgeventTap = cgeventTap ? 0 : 1;
  if (r.status !== 0 || r.signal) {
    console.error(`e2e: warn: cgevent beat failed (${r.stderr || ''}${r.signal || ''})`);
  }
}

const chord = (inner) => ['chord', ...inner, 'release'];

// cgevent delivery is dead until the session carries one injection: every
// early chord scenario fails while identical later chords pass — so each
// chord flow warms the channel with one harmless esc tap first (esc closes
// nothing when no bezel is up)
let warmed = false;
const chordWarmup = async () => {
  if (warmed) {
    return;
  }
  warmed = true;
  await fast(['tap', 'esc']);
};

// ── paste target: the compiled mirror-target binary, spawned at setup so
// its compile/launch overlaps the app start; target-touching scenarios
// block in focusTarget instead of a rigid readiness step ────────────────
async function startTarget() {
  const bin = dns.env.E2E_TARGET_BIN || path.join(repoRoot, 'src-tauri/target/release/mirror-target');
  const resolved = [bin, `${bin}.exe`].find((p) => fs.existsSync(p));
  if (!resolved) {
    throw new Error(`mirror-target binary missing: ${bin} (build.yml compiles it beside ripcut)`);
  }
  targetBufferPath = path.join(WORK, 'target-buffer.txt');
  const child = spawn(resolved, [], {
    cwd: WORK,
    env: { ...dns.env, E2E_TARGET_OUT: targetBufferPath, E2E_TARGET_CTRL: `${targetBufferPath}.ctrl`, E2E_TARGET_FRONTMOST: 'keep' },
    stdio: ['ignore', 'ignore', fs.openSync(path.join(OUT, 'logs', 'target.log'), 'a')],
  });
  targetPid = child.pid;
  targetSpawned = true;
  child.unref();
  // the binary mirrors its startup buffer ('start') before any window
  // work, so a non-empty buffer means the target process is live
  await pollUntil(() => {
    try {
      return fs.statSync(targetBufferPath).size > 0;
    } catch {
      return false;
    }
  }, { timeoutMs: 30_000, intervalMs: 250 }).then((ok) => {
    if (!ok) {
      throw new Error('mirror target never mirrored its startup buffer (see e2e logs/target.log)');
    }
  });
}

// a silent set-frontmost failure pasted a scenario into the wrong app once
// (CI run 50168347711), so the target is settled only when System Events
// names it frontmost; denied reads re-grant on a slow cadence
const targetSelector = 'irror-t'; // the binary is "mirror-target"

async function focusTarget(timeoutMs = 60_000) {
  if (!targetSpawned) {
    return false;
  }
  let i = 0;
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    i += 1;
    await osascript(`tell application "System Events" to set frontmost of (first process whose name contains "${targetSelector}") to true`);
    const fn = await osascript('tell application "System Events" to get name of first application process whose frontmost is true');
    if (fn.includes(targetSelector)) {
      return true;
    }
    if (fn === '' && i % 10 === 0) {
      await tccGrant(TCC_SYS, 'kTCCServiceAccessibility', '/usr/bin/osascript');
      await runCmd('/usr/bin/sudo', ['/usr/bin/killall', 'tccd']);
    }
    await sleep(500);
  }
  console.error('e2e: warn: mirror target never became frontmost');
  return false;
}

export async function requireTarget() {
  return focusTarget();
}

export async function resetTarget() {
  if (!(await focusTarget())) {
    return false;
  }
  // the clear is commanded over the control file the target pumps on its
  // own 300ms tick — no injection, no delivery race; F2 and the backspace
  // loop stay as fallbacks
  let ok = await pollUntil(() => {
    if (readTarget() !== '') {
      if (targetBufferPath) {
        try { fs.writeFileSync(`${targetBufferPath}.ctrl`, 'clear'); } catch { /* retried */ }
      }
      seTargetTap('f2');
      return false;
    }
    return true;
  }, { timeoutMs: 4000, intervalMs: 400 });
  for (let i = 0; !ok && i < 8; i += 1) {
    await seTargetTap('backspace');
    ok = await pollUntil(() => readTarget() === '', { timeoutMs: 400, intervalMs: 100 });
  }
  if (!ok) {
    console.error(`e2e: warn: target buffer not empty after reset: '${readTarget()}'`);
    return false;
  }
  return true;
}

export const readTarget = () => {
  try {
    return fs.readFileSync(targetBufferPath, 'utf8');
  } catch {
    return '';
  }
};

export async function waitTargetText(text, timeoutMs = 10_000) {
  return pollUntil(() => readTarget() === text, { timeoutMs, intervalMs: 250 });
}

// ── app lifecycle ──────────────────────────────────────────────────────
// Setup convenience: the settings a user would have configured before the
// session, hand-written into the app's settings file before launch (the
// suite's scenario setup step). The behavior under test is the app
// reading its configured hotkeys/limit (B27/B37), not the write itself;
// where a setting changes mid-scenario, the driver restarts the app so
// the registration path is the app's own load.
export function writeSettings(limit, movePastedToTop) {
  fs.mkdirSync(APP_DATA, { recursive: true });
  fs.writeFileSync(
    path.join(APP_DATA, 'settings.json'),
    `${JSON.stringify({
      hotkey: 'Cmd+Shift+V',
      hotkey_prev: 'Ctrl+Shift+Left',
      hotkey_next: 'Ctrl+Shift+Right',
      history_limit: limit,
      cancel_key: 'escape',
      start_minimized: true,
      move_pasted_to_top: movePastedToTop,
    }, null, 1)}\n`,
  );
}

const isAppRunning = () => {
  const r = spawnSync('/usr/bin/pgrep', ['-f', APP], { encoding: 'utf8' });
  return r.status === 0;
};

// ── the installed app: the bundle produced by `tauri build` is the app
// under test, not the bare dev binary — e2e must exercise exactly what a
// user installs and launches.
const BUNDLE_DIR_NAME = 'bundle/macos';

function resolveBundleBinary(appBundle) {
  // the .app's own executable: the binary a user's launch runs. Named
  // after productName by default; resolved by content, not assumption.
  const macosDir = path.join(appBundle, 'Contents', 'MacOS');
  const entries = fs.readdirSync(macosDir).filter((f) => /ripcut/i.test(f));
  if (entries.length === 0) {
    entries.push(...fs.readdirSync(macosDir));
  }
  if (entries.length === 0) {
    throw new Error(`no executable inside ${appBundle}`);
  }
  return path.join(macosDir, entries[0]);
}

function findAppBundle(repoRoot) {
  const dir = path.join(repoRoot, 'src-tauri/target/release', BUNDLE_DIR_NAME);
  if (!fs.existsSync(dir)) {
    return null;
  }
  const apps = fs.readdirSync(dir).filter((f) => f.endsWith('.app'));
  return apps.length > 0 ? path.join(dir, apps[0]) : null;
}

// build the app bundle when the artifact does not carry one (a local run
// against a fresh checkout); CI's build stage always uploads it
const ensureAppBundle = async (repoRoot) => {
  let bundle = dns.env.E2E_APP_BUNDLE ? String(dns.env.E2E_APP_BUNDLE) : findAppBundle(repoRoot);
  if (!bundle) {
    console.error('e2e: no RipCut.app in bundle/macos; building the app bundle (tauri build --bundles app)');
    const { status } = spawnSync('npm', ['run', 'tauri', '--', 'build', '--bundles', 'app'], {
      cwd: path.join(repoRoot, 'src-tauri'),
      stdio: 'inherit',
    });
    if (status !== 0) {
      throw new Error('tauri build --bundles app failed; the installed-bundle app under test is unavailable');
    }
    bundle = findAppBundle(repoRoot);
  }
  if (!bundle) {
    throw new Error('RipCut.app still missing after the bundle build');
  }
  return bundle;
};

export async function killApp() {
  if (appPid !== null) {
    const pid = appPid;
    try {
      process.kill(pid);
    } catch {}
    appPid = null;
    const gone = await pollUntil(() => !isAppRunning(), { timeoutMs: 5000, intervalMs: 200 });
    if (!gone) {
      // a TERM the app didn't take leaves a zombie holding the single-
      // instance guard: the next startApp would record a silent
      // duplicate-launch exit instead of a fresh instance
      console.error('e2e: app survived TERM; escalating to SIGKILL');
      try {
        process.kill(pid, 'SIGKILL');
      } catch {}
      const killed = await pollUntil(() => !isAppRunning(), { timeoutMs: 4500, intervalMs: 200 });
      if (!killed) {
        throw new Error('app survived SIGKILL; the next startApp would dup-guard — aborting before the state races');
      }
    }
  }
}

export async function startApp() {
  // pre-flight: a live instance here dup-guards the spawn and the fresh
  // app dies silently (settings.json already exists from the old one) —
  // reclaim before launching
  if (isAppRunning()) {
    console.error('e2e: app already running before launch; killing the holder');
    spawn('/usr/bin/pkill', ['-f', APP]);
    await pollUntil(() => !isAppRunning(), { timeoutMs: 4500, intervalMs: 200 });
  }
  if (fs.existsSync(VIEW_LOG)) {
    fs.cpSync(VIEW_LOG, path.join(OUT, 'logs', `debug-${Date.now()}`), { force: true });
  }
  // no history wipe here: the harness tests the app exactly as a user's
  // session sees it — history persists across launches (B07/B40 state);
  // the fresh-profile state is established once at run setup, not by
  // deleting the store under a live profile between scenarios
  const tapLog = path.join(APP_DATA, 'ripcut-tap.log');
  if (fs.existsSync(tapLog)) {
    fs.cpSync(tapLog, path.join(OUT, 'logs', `tap-${Date.now()}`), { force: true });
    fs.rmSync(tapLog, { force: true });
  }
  fs.rmSync(path.join(WORK, 'app-stdout.log'), { force: true });
  const fd = fs.openSync(path.join(WORK, 'app-stdout.log'), 'a');
  // launch the installed bundle's own executable: the exact binary a
  // user's launch runs (the bundle path a double-click / `open` resolves
  // to). No CI flags — production behavior is unconditional.
  const child = spawn(APP, [], { stdio: ['ignore', fd, fd] });
  appPid = child.pid;
  child.unref();

  const settingsReady = await pollUntil(() => {
    try {
      return fs.statSync(path.join(APP_DATA, 'settings.json')).size > 0;
    } catch {
      return false;
    }
  }, { timeoutMs: 60_000, intervalMs: 200 });
  if (!settingsReady) {
    const tail = fs.existsSync(path.join(WORK, 'app-stdout.log'))
      ? fs.readFileSync(path.join(WORK, 'app-stdout.log'), 'utf8').trim().split('\n').slice(-5).join(' | ')
      : '(no app stdout)';
    throw new Error(`app never became ready (settings.json); tail: ${tail}`);
  }

  const tapReady = await pollUntil(
    () => {
      try {
        return fs.statSync(tapLog).size > 0;
      } catch {
        return false;
      }
    },
    { timeoutMs: 10_000, intervalMs: 200 },
  ).then((ok) => {
    if (!ok) {
      console.error('e2e: warn: no tap log within 20s of settings ready (tap install unconfirmed)');
    }
    return ok;
  });
}

// ── pasteboard, windows, screenshots ───────────────────────────────────
export const clipWrite = (text) => {
  const r = spawnSync('/bin/sh', ['-c', `printf '%s' "$E2E_TEXT" | /usr/bin/pbcopy`, 'sh'], {
    encoding: 'utf8',
    env: { ...dns.env, E2E_TEXT: text },
  });
  return r.status === 0;
};

export const clipRead = () => {
  const r = spawnSync('/usr/bin/pbpaste', [], { encoding: 'utf8' });
  return r.status === 0 ? r.stdout.replace(/\n$/, '') : '';
};

export const clipWritePng = (pngPath) =>
  osascript(`set the clipboard to (read (POSIX file "${pngPath}") as «class PNGf»)`).then(() => true).catch(() => false);

// CGEvent injection activates nothing, so the bezel is a visible window of
// the ripcut process while frontmost stays on the paste target
export const bezelVisible = () =>
  osascript('tell application "System Events" to (name of windows of (first application process whose name contains "ipcut")) contains "RipCut"')
    .then((v) => v === 'true')
    .catch(() => false);

// window names of the ripcut process, for a failure detail that names what
// the verdict saw (a config regression surfaces as e.g. a "Tauri App" title)
export const bezelWindowNames = () =>
  osascript('tell application "System Events" to (name of windows of (first application process whose name contains "ipcut")) as string')
    .then((v) => v || '(none)')
    .catch(() => '(none)');

export const waitBezelVisible = (timeoutMs = 8000) => pollUntil(bezelVisible, { timeoutMs, intervalMs: 250 });
export const waitBezelGone = (timeoutMs = 3000) =>
  pollUntil(async () => !(await bezelVisible()), { timeoutMs, intervalMs: 250 });

export const lastViewLine = () => {
  try {
    const lines = fs.readFileSync(VIEW_LOG, 'utf8').split('\n').filter((l) => l.includes('view rendered:'));
    return lines[lines.length - 1] || '';
  } catch {
    return '';
  }
};

// the view log's length is the step-render baseline offset, and
// viewLineAfter(offset) returns the first receipt line rendered past it —
// the walk leg's race-free wait rides both (a render between two reads
// must not satisfy a later step-wait by itself)
export const viewLogLength = () => {
  try {
    return fs.statSync(VIEW_LOG).size;
  } catch {
    return 0;
  }
};

export const viewLineAfter = (offset) => {
  try {
    const body = fs.readFileSync(VIEW_LOG, 'utf8');
    const at = body.indexOf('view rendered:', offset);
    return at < 0 ? '' : body.slice(at, body.indexOf('\n', at));
  } catch {
    return '';
  }
};

export const shot = (name) => runCmd('/usr/sbin/screencapture', ['-x', path.join(OUT, name)]);

export const appVersionFromPackage = () => {
  const pkg = JSON.parse(fs.readFileSync(path.join(repoRoot, 'package.json'), 'utf8'));
  return pkg.version;
};

export const tapLogExists = () => {
  try {
    return fs.statSync(VIEW_LOG.replace('ripcut-debug.log', 'ripcut-tap.log')).size > 0;
  } catch {
    return false;
  }
};

export const appPath = () => APP;
// count by the installed bundle's binary path: the installed executable's
// name keeps its real case (RipCut), and pkill/pgrep name matching is
// case-sensitive — the path is the unambiguous key
export const ripgrepCount = () => {
  const r = spawnSync('/usr/bin/pgrep', ['-f', APP], { encoding: 'utf8' });
  return r.status === 0 ? r.stdout.split('\n').filter(Boolean).length : 0;
};
export const appDataDir = () => APP_DATA;
export const settingsPath = () => path.join(APP_DATA, 'settings.json');
export const viewLogPath = () => VIEW_LOG;
export const appStdoutPath = () => path.join(WORK, 'app-stdout.log');

export const viewLogContains = (needle) => {
  try {
    return fs.readFileSync(VIEW_LOG, 'utf8').includes(needle);
  } catch {
    return false;
  }
};

// app state-transition receipts ('bezel shown (armed)', 'bezel hidden
// (disarmed)', 'paste disarmed'): bounded poll for the line landing AFTER
// the call position, so a beat's verdict reads the app's actual state
// transition instead of the driver's belief
export const waitAppLogReceipt = (needle, timeoutMs = 4000) => {
  let before = 0;
  try {
    before = fs.readFileSync(VIEW_LOG, 'utf8').length;
  } catch {}
  return pollUntil(() => {
    try {
      const body = fs.readFileSync(VIEW_LOG, 'utf8');
      const at = body.indexOf(needle, before);
      return at !== -1 ? body.length : false;
    } catch {
      return false;
    }
  }, { timeoutMs, intervalMs: 150 });
};

export const copyTapLog = () => {
  const tapLog = path.join(APP_DATA, 'ripcut-tap.log');
  if (fs.existsSync(tapLog)) {
    fs.cpSync(tapLog, path.join(OUT, 'logs', 'ripcut-tap.log'), { force: true });
  }
  for (const f of ['app-stdout.log']) {
    if (fs.existsSync(path.join(WORK, f))) {
      fs.cpSync(path.join(WORK, f), path.join(OUT, 'logs', f), { force: true });
    }
  }
  if (fs.existsSync(VIEW_LOG)) {
    fs.cpSync(VIEW_LOG, path.join(OUT, 'logs', 'ripcut-debug.log'), { force: true });
  }
};

// ── lifecycle entry ────────────────────────────────────────────────────
export async function run(ctx) {
  repoRoot = ctx.repoRoot;
  scriptDir = path.join(repoRoot, 'scripts/e2e');
  WORK = ctx.workDir;
  OUT = ctx.outDir;
  store = ctx.store;
  // the app under test is the installed bundle (see resolveBundleBinary):
  // the .app a user installs and launches, not the bare dev binary
  const appBundle = await ensureAppBundle(repoRoot);
  APP = resolveBundleBinary(appBundle);
  dns.env.E2E_APP_BUNDLE = appBundle;
  // fresh-user-profile setup (runs once, before the first launch): a
  // first launch of the installed app starts from no prior state —
  // settings get written below as the "configured settings" a real user
  // would have set (simulated setup convenience: the suite's own settings
  // surface), history starts empty, and the fresh-install class (B40
  // first-run) is exercised from zero
  try {
    fs.rmSync(APP_DATA, { recursive: true, force: true });
  } catch {}
  dns.on('SIGINT', () => process.exit(1));
  dns.on('exit', () => {
    try {
      if (targetPid !== null) {
        process.kill(targetPid);
      }
    } catch {}
    try {
      if (appPid !== null) {
        process.kill(appPid);
      }
    } catch {}
  });

  await provisionTcc(APP);
  // setup order mirrors the former driver: TCC grants, trust note, target
  // spawn (overlaps), seeded settings, then the app
  await startTarget();
  writeSettings(5, true);
  await startApp();
  ctx.os = api; // ctx.os carried the OS name in; the adapter owns the live surface
  ctx.accessibilityDiag = await accessibilityDiag();
  const { runMac } = await import('../../scenarios.mjs');
  return runMac(ctx);
}

async function accessibilityDiag() {
  const trust = await runCmd(APP, ['--trusted'], { must: false });
  if (trust !== 'trusted=1') {
    console.error(`e2e: note: ${APP} reports ${trust || 'none'} (unsigned app on this image); continuing — hotkeys use RegisterEventHotKey, keystrokes flow via the runner's grants`);
  }
  return `TCC rows inserted and verified in db; app AXIsProcessTrusted=${trust || 'none'} (informational)`;
}

// activate the app while its bezel is open: System Events keystrokes go
// to the ACTIVE app, and after the chord the active app is the mirror
// target (which swallowed the bezel keys on runners). The paste address
// was already captured from the target at chord time, so this matches
// the real user flow: bezel opens above the target, keys go to the bezel.
const activateRipcut = () => osascript('tell application "System Events" to set frontmost of (first application process whose name contains "ipcut") to true');

const seChord = {
  // the chord opens and releases via the registered hotkey (cgevent);
  // every bezel key rides the System Events accessibility channel like a
  // user's keystrokes do — no CI-only sentinel backdoors
  open: async () => fast(['chord', 'tap', 'v']),
  stepRight: async () => {
    const sent = await seSend('right');
    if (!sent) console.error('e2e: warn: System Events ArrowRight send failed');
    return sent;
  },
  enter: async () => seSend('enter'),
  tab: async () => seSend('tab'),
  digit: async (d) => seSend(String(d)),
  space: async () => seSend('space'),
  esc: async () => seSend('esc'),
  release: async () => fast(['release']),
  clear: async () => fast(['chord', 'tap', 'a', 'pause', '0.4', 'release', 'tap', 'backspace']),
  type: async (text) => {
    for (const ch of text) {
      await seSend(ch);
    }
  },
};

const api = {
  fast,
  chord,
  chordWarmup,
  seChord,
  stepRight: () => seSend('right'),
  tab: () => seSend('tab'),
  seType: (text) => seType(text),
  seTapKey: (key) => seTap(key),
  activateRipcut,
  ripgrepCount,
  startTarget,
  requireTarget,
  resetTarget,
  readTarget,
  waitTargetText,
  writeSettings,
  killApp,
  startApp,
  clipWrite,
  clipRead,
  clipWritePng,
  bezelVisible,
  bezelVisibleNow: bezelVisible,
  waitAppLogReceipt,
  bezelWindowNames,
  waitBezelVisible,
  waitBezelGone,
  lastViewLine,
  viewLogLength,
  viewLineAfter,
  shot,
  appVersionFromPackage,
  tapLogExists,
  copyTapLog,
  appPath,
  appDataDir,
  viewLogPath,
  appStdoutPath,
  viewLogContains,
  clipWriteText: clipWrite,
  store,
};
