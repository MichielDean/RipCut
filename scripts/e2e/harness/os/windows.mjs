// os/windows.mjs — the Windows adapter: a persistent PowerShell beat
// server (winbeat.ps1) owns SendInput key state (held chords keep their
// held modifiers across beats, which SendKeys per-beat cannot do), the
// STA WinForms Clipboard, and GDI screenshots. A faithful port of the
// former e2e-windows.ps1 driver for the shared engine.
import { spawn, spawnSync } from 'node:child_process';
import dns from 'node:process';
import fs from 'node:fs';
import path from 'node:path';
import { sleep, pollUntil } from '../lib/poll.mjs';

let repoRoot;
let scriptDir;
let WORK;
let OUT;
let APP;
let APP_DATA;
let VIEW_LOG;
let store;
let beat = null;
let appProcId = null;

const VK = {
  ESC: '0x1B',
  TAB: '0x09',
  RETURN: '0x0D',
  LEFT: '0x25',
  RIGHT: '0x27',
  SPACE: '0x20',
  CTRL: '0x11',
  SHIFT: '0x10',
  V: '0x56',
};

// one beat command; replies "ok <result>" or "err <urlencoded message>"
async function startBeatServer() {
  const script = path.join(scriptDir, 'harness', 'lib', 'winbeat.ps1');
  beat = spawn('powershell', ['-NoProfile', '-STA', '-ExecutionPolicy', 'Bypass', '-File', script], {
    cwd: WORK,
    windowsVerbatimArguments: false,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  const ready = await pollUntil(async () => {
    const reply = await beatSend('sleep 0');
    return reply.ok;
  }, { timeoutMs: 20_000, intervalMs: 500 });
  if (!ready) {
    throw new Error('beat server never became ready');
  }
}

// a beat command through the persistent server: write the line, wait for
// (and consume) the matching "ok ..." reply line
let pendingOutput = '';
function beatSend(line) {
  return new Promise((resolve) => {
    beat.stdin.write(`${line}\n`);
    const onData = (chunk) => {
      pendingOutput += chunk.toString();
      const nl = pendingOutput.indexOf('\n');
      if (nl === -1) {
        return;
      }
      const reply = pendingOutput.slice(0, nl).trim();
      pendingOutput = pendingOutput.slice(nl + 1);
      beat.stdout.removeListener('data', onData);
      resolve(reply.startsWith('ok') ? { ok: true, result: reply.slice(3) } : { ok: false, error: reply });
    };
    beat.stdout.on('data', onData);
  });
}

// ── beats (the driver's exact hold-and-release primitive) ─────────────
const keyDown = (vk) => beatSend(`keydown ${vk}`);
const keyUp = (vk) => beatSend(`keyup ${vk}`);
async function tap(vk) {
  // SendInput pacing: the keydown->keyup gap the injection protocol needs
  // (also enforced server-side); state is always verified by polls after
  await beatSend(`tap ${vk}`);
  await sleep(120);
}

// hold ctrl+shift, tap V (bezel opens; the mirror target's window is
// captured by the app for the later paste), optional bezel keys while the
// modifiers stay held, then release Ctrl → paste. Release order mirrors a
// human hand: v taps inside the hold, ctrl up first, shift up after.
async function openBezel() {
  await keyUp(VK.CTRL); // defensive: a stale hold would eat the opener
  await keyUp(VK.SHIFT);
  await keyDown(VK.CTRL);
  await keyDown(VK.SHIFT);
  await sleep(120);
  await tap(VK.V);
}

// the chord's release is the clipboard-write trigger: state is verified
// reactively by each caller's poll (mirror buffer gains the selection,
// store front changes); the beat itself needs no settle
async function closeChord() {
  await keyUp(VK.CTRL);
  await keyUp(VK.SHIFT);
}

// ── clipboard (STA, through the beat server) ───────────────────────────
const clipWrite = async (text) => {
  const inFd = beatSend(`clipset-b64 ${Buffer.from(text, 'utf8').toString('base64')}`);
  return inFd.ok;
};

const clipWritePng = async (pngPath) => {
  const r = await beatSend(`clipimg ${pngPath}`);
  return r.ok ? '' : r.error;
};

const clipRead = async () => {
  const r = await beatSend('clipgettext');
  return r.ok ? r.result : '';
};

// ── paste target: the compiled mirror-target binary ────────────────────
let targetChild = null;
let secondTargetPath = null;
let secondTargetChild = null;

async function startTarget() {
  const bin = dns.env.E2E_TARGET_BIN || path.join(repoRoot, 'src-tauri/target/release/mirror-target');
  const resolved = fs.existsSync(bin) ? bin : `${bin}.exe`;
  if (!fs.existsSync(resolved)) {
    throw new Error(`mirror-target binary missing: ${bin}`);
  }
  const bufferPath = path.join(WORK, 'target-buffer.txt');
  const fd = fs.openSync(path.join(OUT, 'logs', 'target.log'), 'a');
  const child = spawn(resolved, [], {
    env: { ...dns.env, E2E_TARGET_OUT: bufferPath },
    stdio: ['ignore', 'ignore', fd],
    detached: true,
  });
  child.unref();
  targetChild = child;
  // readiness: the startup buffer mirror + the owner daemon for the
  // foreground claim are both observable
  const ok = await pollUntil(() => {
    try {
      return fs.statSync(bufferPath).size > 0;
    } catch {
      return false;
    }
  }, { timeoutMs: 30_000, intervalMs: 400 });
  if (!ok) {
    throw new Error('mirror target never mirrored its startup buffer');
  }
  await focusTarget();
  dns.on('exit', () => {
    try {
      process.kill(child.pid);
    } catch {}
  });
  return bufferPath;
}

// ── the second paste target: the paste-address guard ───────────────────
// The dictation delivery must address the app focused at delivery. This
// second instance lets the address leg prove exactly that: a bezel
// interlude over the first target, the delivery focused on the second,
// and the transcript has to land in the focused one.

async function startSecondTarget() {
  if (secondTargetChild) {
    return secondTargetPath;
  }
  const bin = dns.env.E2E_TARGET_BIN || path.join(repoRoot, 'src-tauri/target/release/mirror-target');
  const resolved = fs.existsSync(bin) ? bin : `${bin}.exe`;
  secondTargetPath = path.join(WORK, 'target-buffer-2.txt');
  const fd = fs.openSync(path.join(OUT, 'logs', 'target-2.log'), 'a');
  secondTargetChild = spawn(resolved, [], {
    env: { ...dns.env, E2E_TARGET_OUT: secondTargetPath },
    stdio: ['ignore', 'ignore', fd],
    detached: true,
  });
  secondTargetChild.unref();
  // same lifecycle contract as the first target: an orphaned focusable
  // window poisons the foreground on every later run on this machine
  dns.on('exit', () => {
    try {
      process.kill(secondTargetChild.pid);
    } catch {}
  });
  const ok = await pollUntil(() => {
    try {
      return fs.statSync(secondTargetPath).size > 0;
    } catch {
      return false;
    }
  }, { timeoutMs: 30_000, intervalMs: 400 });
  if (!ok) {
    throw new Error('the second mirror target never mirrored its startup buffer');
  }
  return secondTargetPath;
}

async function focusSecondTarget(timeoutMs = 20_000) {
  if (!secondTargetChild?.pid) {
    console.error('e2e: warn: second mirror target not started');
    return false;
  }
  const pid = secondTargetChild.pid;
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    await beatSend(`fg ${pid}`);
    const fg = (await beatSend('getfg')).result;
    if (fg === String(pid)) {
      return true;
    }
    await sleep(300);
  }
  console.error('e2e: warn: the second target window never took the foreground');
  return false;
}

function readSecondTarget() {
  try {
    return fs.readFileSync(secondTargetPath, 'utf8');
  } catch {
    return '';
  }
}

// AppActivate is async: poll until the target process actually owns the
// foreground window (falls through if the platform lied)
async function focusTarget(timeoutMs = 20_000) {
  const targetPid = mirrorTargetPid();
  if (!targetPid) {
    console.error('e2e: warn: mirror target pid unknown');
    return false;
  }
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    await beatSend(`fg ${targetPid}`);
    const fg = (await beatSend('getfg')).result;
    if (fg === String(targetPid)) {
      return true;
    }
    await sleep(300);
  }
  console.error('e2e: warn: target window never took the foreground');
  return false;
}

function mirrorTargetPid() {
  // the known child pid first: with the second target running, a
  // process-name lookup cannot tell the two apart
  if (targetChild?.pid) {
    return targetChild.pid;
  }
  // fallback for callers before startTarget's child exists: the FIRST
  // instance owns the process list first only because startTarget always
  // runs (and stores its child) before any focus call — startSecondTarget
  // never precedes it, and this fallback must never run with two live
  // instances (the second target is addressed by its own child pid only)
  const r = spawnSync('powershell', ['-NoProfile', '-Command', "(Get-Process mirror-target -ErrorAction SilentlyContinue | Select-Object -First 1).Id"], {
    encoding: 'utf8',
  });
  return (r.stdout || '').trim();
}

export const readTarget = () => {
  const p = path.join(WORK, 'target-buffer.txt');
  try {
    return fs.readFileSync(p, 'utf8');
  } catch {
    return '';
  }
};

const waitTargetText = (text, timeoutMs = 15_000) =>
  pollUntil(() => {
    const got = readTarget();
    return got === text || got.endsWith(text === '' && got === '' ? '' : text === '' ? '\u0000impossible' : text) || (text === '' ? got.trim() === '' : false) || (text !== '' && got === text);
  }, { timeoutMs, intervalMs: 250 });

const waitTargetEndsWith = (expected, timeoutMs = 15_000) =>
  pollUntil(() => readTarget().endsWith(expected), { timeoutMs, intervalMs: 250 });

async function resetTarget() {
  if (!(await focusTarget())) {
    console.error('e2e: warn: windows target never took the foreground; the clear below may land elsewhere');
  }
  await beatSend('keys ^a{DEL}');
  await pollUntil(() => readTarget().trim() === '', { timeoutMs: 5000, intervalMs: 250 });
}

// ── app lifecycle ──────────────────────────────────────────────────────
// ── dictation pill: chord injection through the beat server, the pill
// window's real facts through pillscan/pilldrag. The dictate chord is
// Ctrl+Shift+D (the settings file the pill beats write); held modifiers
// keep their state across keydown/keyup beats.
// ── the installed app: the NSIS bundle is the app under test — installed
// silently the way a user installs it, then launched from its installed
// location. The bare dev binary never runs.
const INSTALLER_DIR = 'src-tauri/target/release/bundle/nsis';
let INSTALLED_EXE = null;

function findInstalledExe() {
  const candidates = [
    path.join(dns.env.LOCALAPPDATA, 'Programs', 'RipCut', 'RipCut.exe'),
    path.join('C:\\Program Files', 'RipCut', 'RipCut.exe'),
  ];
  const found = candidates.find((p) => fs.existsSync(p));
  if (!found) {
    const probe = spawnSync('powershell', ['-NoProfile', '-Command',
      "@(Get-ChildItem \"$env:LOCALAPPDATA\\Programs\" -Recurse -Filter 'RipCut.exe' -ErrorAction SilentlyContinue | Select-Object -First 1).FullName"], { encoding: 'utf8' });
    const alt = (probe.stdout || '').trim();
    return alt || null;
  }
  return found;
}

// silent NSIS install (the user's own flow, unattended): per-user install
// under %LOCALAPPDATA%\Programs\RipCut
const installBundle = async (repoRoot) => {
  const installed = findInstalledExe();
  if (installed) {
    return installed;
  }
  const dir = path.join(repoRoot, INSTALLER_DIR);
  const setups = fs.existsSync(dir)
    ? fs.readdirSync(dir).filter((f) => f.toLowerCase().endsWith('.exe') && !f.startsWith('uninstall'))
    : [];
  if (setups.length === 0) {
    console.error('e2e: no RipCut.app in bundle/nsis; building the NSIS bundle (tauri build --bundles nsis)');
    const r = spawnSync('npm', ['run', 'tauri', '--', 'build', '--bundles', 'nsis'], {
      cwd: path.join(repoRoot, 'src-tauri'),
      stdio: 'inherit',
    });
    if (r.status !== 0) {
      throw new Error('tauri build --bundles nsis failed; the installed app under test is unavailable');
    }
    setups.push(...fs.readdirSync(dir).filter((f) => f.toLowerCase().endsWith('.exe')));
  }
  const setup = path.join(dir, setups[0]);
  const r = spawnSync('powershell', ['-NoProfile', '-Command',
    `$p = Start-Process -FilePath '${setup}' -ArgumentList '/S' -Wait -PassThru; exit $p.ExitCode`], { encoding: 'utf8' });
  if (r.status !== 0) {
    throw new Error(`silent NSIS install failed (exit ${r.status}): ${(r.stderr || r.stdout || '').slice(0, 200)}`);
  }
  const exe = await pollUntil(() => findInstalledExe(), { timeoutMs: 15_000, intervalMs: 500 });
  if (!exe) {
    throw new Error('silent NSIS install completed but no installed RipCut.exe found');
  }
  return exe;
};

const dictateDown = async () => {
  await keyDown(VK.CTRL);
  await keyDown(VK.SHIFT);
  await keyDown('0x44');
};

const dictateUp = async () => {
  await keyUp('0x44');
  await keyUp(VK.SHIFT);
  await keyUp(VK.CTRL);
};

// the resend chord (#198): Ctrl+Shift+R, the settings the dictation beats
// write — the press re-pastes the slot head, the release decides nothing.
// The press is the suite's only down->up hotkey tap that must not ride
// the hold legs' pacing, so the gap the SendInput protocol needs lives
// here (the same `tap` primitive enforces 60ms server-side; the pill
// pattern's hold legs never need it because the modifiers stay held)
const resendDown = async () => {
  await keyDown(VK.CTRL);
  await keyDown(VK.SHIFT);
  // paced through the beat server's own tap (the keydown->keyup gap the
  // injection protocol needs); its reply envelope is the leg's evidence
  const tapped = await beatSend('tap 0x52');
  await sleep(120);
  return tapped;
};

const resendUp = async () => {
  await keyUp(VK.SHIFT);
  return keyUp(VK.CTRL); // both replies checked as the leg's own evidence
};

const pillRect = async () => {
  const r = await beatSend('pillscan');
  if (!r.ok || !r.result) return null;
  const [x, y, w, h] = r.result.split(' ').map((n) => parseInt(n, 10));
  return { x, y, w, h };
};

const waitPillVisible = (timeoutMs = 10_000) =>
  pollUntil(async () => (await pillRect()) !== null, { timeoutMs, intervalMs: 250 });

const waitPillGone = (timeoutMs = 12_000) =>
  pollUntil(async () => (await pillRect()) === null, { timeoutMs, intervalMs: 250 });

const pillClick = async (frac) => {
  const rect = await pillRect();
  if (!rect) return false;
  const r = await beatSend(`pillclick ${rect.x + Math.round(rect.w * frac)} ${rect.y + Math.round(rect.h / 2)}`);
  return r.ok;
};

const pillDrag = async (dx) => {
  const r = await beatSend(`pilldrag ${dx}`);
  return r.ok ? parseInt(r.result, 10) : 0;
};


const setDictationSettings = async () => {  const settingsPath = path.join(APP_DATA, 'settings.json');
  let settings = {};
  try {
    settings = JSON.parse(fs.readFileSync(settingsPath, 'utf8'));
  } catch {}
  settings.hotkey_dictate = 'Ctrl+Shift+D';
  settings.hotkey_resend = 'Ctrl+Shift+R';
  settings.dictation_trigger_mode = 'hold';
  fs.writeFileSync(settingsPath, `${JSON.stringify(settings)}\n`);
  // restart the app so the chord re-registers and the stub endpoint env
  // (pill beats set dns.env) rides the fresh process
  await killApp();
  await startApp();
};

const writeSettings = (limit, movePastedToTop) => {
  fs.mkdirSync(APP_DATA, { recursive: true });
  fs.writeFileSync(
    path.join(APP_DATA, 'settings.json'),
    `${JSON.stringify({
      hotkey: 'Ctrl+Shift+V',
      hotkey_prev: 'Ctrl+Shift+Left',
      hotkey_next: 'Ctrl+Shift+Right',
      history_limit: limit,
      start_minimized: true,
      move_pasted_to_top: movePastedToTop,
      // pinned so the esc-cancels scenario exercises the bound key exactly
      cancel_key: 'space',
    })}\n`,
  );
};

const ripcupCount = () => {
  const r = spawnSync('powershell', ['-NoProfile', '-Command', '(Get-Process -Name ripcut -ErrorAction SilentlyContinue).Count'], { encoding: 'utf8' });
  return parseInt((r.stdout || '0').trim(), 10) || 0;
};

const killApp = async () => {
  spawnSync('powershell', ['-NoProfile', '-Command', "Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue"], { encoding: 'utf8' });
  await pollUntil(() => ripcupCount() === 0, { timeoutMs: 5000, intervalMs: 250 });
};

const startApp = async (extraArgs = []) => {
  // no history wipe: the app is tested with the persistence state a user's
  // session carries across launches (B07/B40); the fresh profile is
  // established once at run setup
  const stdout = fs.openSync(path.join(WORK, 'app-stdout.log'), 'a');
  const stderr = fs.openSync(path.join(WORK, 'app-stderr.log'), 'a');
  const child = spawn(APP, extraArgs, { stdio: ['ignore', stdout, stderr], detached: true, env: dns.env });
  child.unref();
  const settingsReady = await pollUntil(() => {
    try {
      return fs.statSync(path.join(APP_DATA, 'settings.json')).size > 0;
    } catch {
      return false;
    }
  }, { timeoutMs: 60_000, intervalMs: 300 });
  if (!settingsReady) {
    throw new Error('app never became ready (settings.json missing)');
  }
  const stdoutPath = path.join(WORK, 'app-stdout.log');
  await pollUntil(() => {
    try {
      return fs.readFileSync(stdoutPath, 'utf8').includes('global shortcuts registered');
    } catch {
      return false;
    }
  }, { timeoutMs: 15_000, intervalMs: 300 }).then((ok) => {
    if (!ok) {
      console.error('e2e: warn: no \'global shortcuts registered\' line in app stdout after 15s');
    }
  });
};

const lastViewLine = () => {
  try {
    const lines = fs.readFileSync(VIEW_LOG, 'utf8').split('\n').filter((l) => l.includes('view rendered:'));
    return lines[lines.length - 1] || '';
  } catch {
    return '';
  }
};

// the step-render baseline: the log length before the step dispatch and
// the first receipt line rendered past it (see scenarios.mjs walk leg)
const viewLogLength = () => {
  try {
    return fs.statSync(VIEW_LOG).size;
  } catch {
    return 0;
  }
};

const viewLineAfter = (offset) => {
  try {
    const body = fs.readFileSync(VIEW_LOG, 'utf8');
    const at = body.indexOf('view rendered:', offset);
    return at < 0 ? '' : body.slice(at, body.indexOf('\n', at));
  } catch {
    return '';
  }
};

const viewLogContains = (needle) => {
  try {
    return fs.readFileSync(VIEW_LOG, 'utf8').includes(needle);
  } catch {
    return false;
  }
};

const shot = (name) => beatSend(`shot ${path.join(OUT, name)}`);

// the bezel is a visible window of the ripcut process (SendInput chords
// reach the global-shortcut layer; the bezel window carries the RipCut title)
const bezelVisible = async () => {
  const r = await beatSend('bezelscan');
  return r.ok && r.result.length > 0;
};

// ── lifecycle entry ───────────────────────────────────────────────────
export async function run(ctx) {
  repoRoot = ctx.repoRoot;
  scriptDir = path.join(repoRoot, 'scripts/e2e');
  WORK = ctx.workDir;
  OUT = ctx.outDir;
  store = ctx.store;
  // the app under test is the installed bundle: NSIS installer produced by
  // the build stage, silently installed, and the installed exe launched
  APP = await installBundle(repoRoot);
  // fresh-user-profile setup (once, before the first launch): a first
  // launch of the installed app starts from no prior state — settings get
  // written below as the "configured settings" a real user would have set
  // (simulated setup convenience), history starts empty, and the
  // fresh-install class (B40 first-run) is exercised from zero
  APP_DATA = path.join(dns.env.APPDATA, 'app.ripcut.desktop');
  try {
    fs.rmSync(APP_DATA, { recursive: true, force: true });
  } catch {}
  VIEW_LOG = path.join(APP_DATA, 'ripcut-debug.log');
  // the store key: the same env the app reads (set by run.mjs). hookdaemon
  // for the installed app resolves beside the installed exe.

  await startBeatServer();
  await startTarget();
  // settings the user would have configured before the session (simulated
  // setup convenience; the behaviors under test are the app reading them,
  // B27/B37)
  writeSettings(5, true);
  await startApp();
  ctx.os = api;
  ctx.os.store = ctx.store;
  ctx.profile = { readbackMatcher: 'endsWith' };
  const win = await import('./windows-scenarios.mjs');
  return win.runWindows(ctx);
}

const api = {
  tap,
  keyDown,
  keyUp,
  openBezel,
  closeChord,
  tapEscape: () => tap(VK.ESC),
  typeText: async (text) => {
    const r = await beatSend(`keys ${encodeURIComponent(text)}`);
    if (!r.ok) {
      console.error(`e2e: warn: typeText failed: ${r.error}`);
    }
  },
  clipWrite,
  clipWritePng,
  clipRead: () => clipRead(),
  store,
  appPath: () => APP,
  appDataDir: () => APP_DATA,
  settingsPath: () => path.join(APP_DATA, 'settings.json'),
  appVersionFromPackage: () => JSON.parse(fs.readFileSync(path.join(repoRoot, 'package.json'), 'utf8')).version,
  lastViewLine,
  viewLogLength,
  viewLineAfter,
  viewLogPath: () => VIEW_LOG,
  appStdoutPath: () => path.join(WORK, 'app-stdout.log'),
  viewLogContains,
  ripgrepCount: ripcupCount,
  readTarget,
  waitTargetText,
  waitTargetEndsWith,
  focusTarget,
  startSecondTarget,
  focusSecondTarget,
  readSecondTarget,
  resetTarget,
  bezelVisible,
  waitBezelVisible: (timeoutMs = 8000) => pollUntil(bezelVisible, { timeoutMs, intervalMs: 250 }),
  waitBezelGone: (timeoutMs = 3000) => pollUntil(async () => !(await bezelVisible()), { timeoutMs, intervalMs: 250 }),
  shot,
  // the registered formats present on the pasteboard right now (the
  // concealed dictation write carries the history-exclusion markers)
  clipboardConcealMarkers: async () => {
    const r = await beatSend('clipmarkers');
    return r.ok ? r.result.split('|').filter(Boolean) : [];
  },
  killApp,
  startApp,
  writeSettings,
  dictateDown,
  dictateUp,
  resendDown,
  resendUp,
  waitPillVisible,
  waitPillGone,
  pillRect,
  pillClick,
  pillDrag,
  setDictationSettings,
  copyTapLog: () => {
    for (const f of ['app-stdout.log', 'app-stderr.log', 'dup-launch.log']) {
      const p = path.join(WORK, f);
      if (fs.existsSync(p)) {
        fs.cpSync(p, path.join(OUT, 'logs', f), { force: true });
      }
    }
    if (fs.existsSync(VIEW_LOG)) {
      fs.cpSync(VIEW_LOG, path.join(OUT, 'logs', 'ripcut-debug.log'), { force: true });
    }
  },
  // the no-stray-console + visible-window checks run through the beat server
  scanConsole: () => beatSend('scanconsole'),
};
