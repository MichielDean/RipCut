// os/linux.mjs — the Linux X11 adapter: Xvfb + openbox (a real WM so
// global grabs, focus return and the overlay behave as in real use),
// xdotool for OS-native injection, xclip for the real system clipboard,
// and the compiled mirror-target as the paste foreground. A faithful
// port of the former e2e-linux.sh driver for the shared engine.
//
// Windows parity on X11: the RECORD key stream owns every key, the bezel
// takes no focus, and the chord release IS the paste. Chord-hold walks
// the bezel through the stream; xdotool's keystrokes that also land in
// the focused mirror target are scratch the readbacks tolerate.
import { execFile, spawn, spawnSync } from 'node:child_process';
import net from 'node:net';
import dns from 'node:process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';
import { sleep, pollUntil } from '../lib/poll.mjs';
import { Store } from '../lib/store.mjs';
import { makeMinimalRedPng } from '../lib/red-png.mjs';

const exec = promisify(execFile);

let repoRoot;
let scriptDir;
let WORK;
let OUT;
let APP;
let APP_DATA;
let APP_CONFIG;
let VIEW_LOG;
let DISPLAY;
let XVFB_PID;
let APP_PID;
let TARGET_WIN;
let store;

const sh = (bin, args, opts = {}) => {
  try {
    return exec(bin, args, { timeout: 30_000, ...opts }).then((r) => `${r.stdout}`.trim());
  } catch {
    return Promise.resolve('');
  }
};

const xdotool = (args, opts = {}) => {
  const envD = dns.env.DISPLAY;
  if (opts.loud) {
    console.error(`e2e: xdotool ${args.join(' ')} display-env=${envD} display-var=${DISPLAY}`);
  }
  const r = spawnSync('/usr/bin/xdotool', args, { encoding: 'utf8', timeout: 10_000, env: { ...dns.env, DISPLAY } });
  if (r.status !== 0 && opts.loud) {
    console.error(`e2e: xdotool ${args.join(' ')} failed: ${r.stderr}`);
  }
  return { stdout: (r.stdout || '').trim(), ok: r.status === 0 };
};

// ── clipboard helpers (real system clipboard) ─────────────────────────
const clipWrite = (text) => {
  // xclip daemonizes an owner and its fork keeps the stdout/stderr pipe
  // ends open forever, which would block spawnSync: stdin comes from a
  // file fd and the other stdio are closed, so spawnSync returns as soon
  // as the direct child exits and the daemon keeps serving the selection
  const stdinFile = path.join(WORK, `clip-stdin-${Date.now()}.txt`);
  fs.writeFileSync(stdinFile, text);
  const inFd = fs.openSync(stdinFile, 'r');
  const r = spawnSync('/bin/sh', [
    '-c',
    `exec setsid /usr/bin/xclip -selection clipboard -in -d ${DISPLAY} < ${stdinFile} > /dev/null 2>&1`,
  ], { stdio: ['ignore', 'ignore', 'ignore'], detached: true, env: { ...dns.env, DISPLAY } });
  fs.closeSync(inFd);
  fs.rmSync(stdinFile, { force: true });
  return r.status === 0;
};

const clipRead = () => {
  const r = spawnSync('/usr/bin/xclip', ['-selection', 'clipboard', '-out', '-d', DISPLAY], {
    encoding: 'utf8',
    timeout: 10_000,
  });
  return r.status === 0 ? r.stdout : '';
};

const clipWritePng = (pngPath) => {
  const r = spawnSync('/usr/bin/xclip', ['-selection', 'clipboard', '-in', '-t', 'image/png', '-i', pngPath, '-d', DISPLAY], {
    encoding: 'utf8',
    timeout: 10_000,
  });
  return r.status === 0;
};

// ── paste target: the compiled mirror-target binary ───────────────────
async function startTarget() {
  const bin = dns.env.E2E_TARGET_BIN || path.join(repoRoot, 'src-tauri/target/release/mirror-target');
  const resolved = [bin, `${bin}.exe`].find((p) => fs.existsSync(p));
  if (!resolved) {
    throw new Error(`mirror-target binary missing: ${bin}`);
  }
  const bufferPath = path.join(WORK, 'target-buffer.txt');
  // GTK's window creation needs a session bus even on bare Xvfb (the
  // portal handshake hangs without one) — same wrapper the app gets
  // the target's GTK portal handshake and the app's share
  // $XDG_RUNTIME_DIR; two dbus sessions publishing portals into one
  // user runtime froze the app's event loop ~1s after start (CI + local)
  // — give the target its own runtime dir
  const targetRtdir = path.join(WORK, 'rtdir-target');
  fs.mkdirSync(targetRtdir, { recursive: true, mode: 0o700 });
  // the binary mirrors its startup buffer before window creation; on X11
  // readiness is the MAPPED WINDOW (windowactivate needs it). A slow
  // portal handshake right after a slow Xvfb spin-up has taken past a
  // full window here (target.log: 'window created' printed near the
  // timeout) — so the spawn retries once with a longer window each take
  let windowId = '';
  for (let take = 1; !windowId && take <= 2; take += 1) {
    if (take > 1) {
      // scoped by path: a bare name sweep kills every mirror-target on
      // a shared box (two gate sessions trample each other's targets)
      spawnSync('/usr/bin/pkill', ['-f', bin], { stdio: 'ignore' });
      console.error('e2e: mirror-target window never mapped; respawning the target');
    }
    const child = spawn('/bin/sh', [
      '-c',
      `exec setsid env DISPLAY=${DISPLAY} E2E_TARGET_OUT=${bufferPath} E2E_TARGET_CTRL=${path.join(WORK, 'target-clear')} E2E_TARGET_EV=${path.join(OUT, 'logs', 'target-ev.log')} GTK_USE_PORTAL=0 XDG_RUNTIME_DIR=${targetRtdir} /usr/bin/dbus-run-session -- ${resolved} >> ${path.join(OUT, 'logs', 'target.log')} 2>&1`,
    ], { stdio: 'ignore', detached: true, env: { ...dns.env, DISPLAY, E2E_TARGET_OUT: bufferPath, E2E_TARGET_CTRL: path.join(WORK, 'target-clear'), E2E_TARGET_EV: path.join(OUT, 'logs', 'target-ev.log'), XDG_RUNTIME_DIR: targetRtdir, GTK_USE_PORTAL: '0' } });
    child.unref();
    const ok = await pollUntil(() => {
      const found = xdotool(['search', '--onlyvisible', '--name', '^RipCutTarget$']).stdout.split('\n').filter(Boolean);
      if (found.length > 0) {
        windowId = found[0];
        return true;
      }
      return false;
    }, { timeoutMs: 120_000, intervalMs: 300 });
    if (!ok && take === 2) {
      throw new Error('RipCutTarget window never appeared (see e2e logs/target.log)');
    }
  }
  // no --sync: on this Xvfb/xdotool combination the activation request
  // makes the server exit cleanly (CI + local, window 0x600004); activate
  // without sync and settle with a poll instead
  xdotool(['windowactivate', windowId], { loud: true });
  TARGET_WIN = windowId;
}

// the window that holds X focus right now: the paste delivers into
// exactly this, so a missed paste names its address instead of a guess
const activeWindowName = () => {
  const id = xdotool(['getactivewindow']).stdout.split('\n').filter(Boolean)[0];
  if (!id) return 'none';
  return xdotool(['getwindowname', id]).stdout.trim() || `id ${id}`;
};

// focus the paste target AND verify
const focusTarget = async () => {
  xdotool(['windowactivate', TARGET_WIN]);
  if (!xdotool(['windowactive', TARGET_WIN]).ok) {
    xdotool(['windowfocus', TARGET_WIN]);
  }
  // observable: the target's window actually holds the focus
  await pollUntil(() => xdotool(['windowactive', TARGET_WIN]).ok, { timeoutMs: 3000, intervalMs: 100 });
};

const readTarget = () => {
  try {
    return fs.readFileSync(path.join(WORK, 'target-buffer.txt'), 'utf8');
  } catch {
    return '';
  }
};

const waitTargetText = (text, timeoutMs = 10_000) =>
  pollUntil(() => readTarget() === text, { timeoutMs, intervalMs: 250 });

async function resetTarget() {
  await focusTarget();
  // clear via the control file: on CI's Xvfb/tao stack the instrument
  // receives only ReceivedImeText (zero KeyboardInput events, target.log
  // histogram), so key delivery of any kind — F2 through System Events,
  // bare XTEST, --window XSendEvent — is undeliverable there. The
  // instrument pumps E2E_TARGET_CTRL on its own 300ms tick; the paste
  // coverage is unaffected (pastes arrive through the app's real
  // paste-back, verified by the run's readbacks).
  fs.rmSync(path.join(WORK, 'target-clear'), { force: true });
  fs.writeFileSync(path.join(WORK, 'target-clear'), 'clear');
  // observable: the buffer mirrors the clear
  await pollUntil(() => readTarget() === '', { timeoutMs: 5000, intervalMs: 150 });
}

// ── the installed app: the deb/AppImage bundle is the app under test.
// The deb installs system-wide via dpkg (the user's own install flow) and
// the app launches as /usr/bin/ripcut; the AppImage is the no-sudo
// fallback, executable in place like a downloaded app. E2E_APP overrides
// for special rigs; the bare dev binary is never the target.
const BUNDLE_DIRS = {
  deb: () => path.join(repoRoot, 'src-tauri/target/release/bundle/deb'),
  appimage: () => path.join(repoRoot, 'src-tauri/target/release/bundle/appimage'),
};

const findDeb = () => {
  const dir = BUNDLE_DIRS.deb();
  return fs.existsSync(dir)
    ? (fs.readdirSync(dir).filter((f) => f.endsWith('.deb'))[0]
      ? path.join(dir, fs.readdirSync(dir).filter((f) => f.endsWith('.deb'))[0]) : null)
    : null;
};
const findAppImage = () => {
  const dir = BUNDLE_DIRS.appimage();
  return fs.existsSync(dir)
    ? (fs.readdirSync(dir).filter((f) => f.endsWith('.AppImage'))[0]
      ? path.join(dir, fs.readdirSync(dir).filter((f) => f.endsWith('.AppImage'))[0]) : null)
    : null;
};

async function resolveInstalledApp() {
  if (dns.env.E2E_APP && fs.existsSync(dns.env.E2E_APP)) {
    return dns.env.E2E_APP;
  }
  if (fs.existsSync('/usr/bin/ripcut')) {
    return '/usr/bin/ripcut';
  }
  const deb = findDeb() ?? findAppImage();
  if (!deb) {
    throw new Error('no installed ripcut and no deb/AppImage bundle (build with: npm run tauri -- build --bundles deb,appimage)');
  }
  if (deb.endsWith('.deb')) {
    const r = spawnSync('sudo', ['-n', 'dpkg', '-i', deb]);
    if (r.status !== 0) {
      throw new Error(`dpkg -i ${deb} failed (exit ${r.status}) — install the bundle before the run`);
    }
    if (!fs.existsSync('/usr/bin/ripcut')) {
      throw new Error('deb installed but /usr/bin/ripcut missing');
    }
    return '/usr/bin/ripcut';
  }
  fs.chmodSync(deb, 0o755);
  return deb;
}

// ── chord beats (chord release IS the paste on the stream model) ──────
const chordOpen = () => {
  xdotool(['keydown', 'ctrl+shift']);
  xdotool(['key', 'v']);
};

// Ctrl comes up first (mirrors a human hand). While the bezel is open and
// armed this is the paste trigger; after a Tab/Return/Escape it is a
// consumed, safe no-op.
const chordRelease = () => {
  xdotool(['keyup', 'ctrl']);
  xdotool(['keyup', 'shift']);
  return sleep(1200);
};

const bezelVisibleNow = () =>
  pollOnceVisible();

async function pollOnceVisible() {
  const r = await xdotool(['search', '--onlyvisible', '--name', '^RipCut$']);
  return r.stdout.length > 0;
}

const waitBezelVisible = (timeoutMs = 10_000) =>
  pollUntil(bezelVisibleNow, { timeoutMs, intervalMs: 500 });

const waitBezelGone = (timeoutMs = 3000) =>
  pollUntil(async () => !(await bezelVisibleNow()), { timeoutMs, intervalMs: 500 });

const shot = (name) => sh('/usr/bin/import', ['-window', 'root', path.join(OUT, name)]);

// ── app lifecycle ─────────────────────────────────────────────────────
const writeSettings = (limit, movePastedToTop) => {
  fs.mkdirSync(APP_CONFIG, { recursive: true });
  fs.writeFileSync(
    path.join(APP_CONFIG, 'settings.json'),
    `${JSON.stringify({
      hotkey: 'Ctrl+Shift+V',
      hotkey_prev: 'Ctrl+Shift+Left',
      hotkey_next: 'Ctrl+Shift+Right',
      history_limit: limit,
      start_minimized: movePastedToTop === undefined ? true : movePastedToTop !== false ? true : true,
      move_pasted_to_top: movePastedToTop,
    }, null, 1)}\n`,
  );
};

const isAppRunning = () => {
  const r = spawnSync('/usr/bin/pgrep', ['-cx', 'ripcut'], { encoding: 'utf8' });
  return r.status === 0 ? parseInt(r.stdout.trim(), 10) > 0 : false;
};

const ripgrepCount = () => {
  const r = spawnSync('/usr/bin/pgrep', ['-cx', 'ripcut'], { encoding: 'utf8' });
  return r.status === 0 ? parseInt(r.stdout.trim(), 10) : 0;
};

// the app's singleton claim is a fixed port bound once per instance
// (src-tauri/src/lib.rs INSTANCE_PORT); a competing launch exits
// silently, so the port's state is the harness's honest liveness probe
const INSTANCE_PORT = 45724;

const singletonPortHeld = () =>
  new Promise((resolve) => {
    const srv = net.createServer();
    srv.once('error', () => resolve(true));
    srv.listen(INSTANCE_PORT, '127.0.0.1', () => srv.close(() => resolve(false)));
  });

// reap the helper processes a leaked or aborted e2e chain left behind:
// every dbus-run-session/portal the harness fathers carries XDG_RUNTIME_DIR
// under its work's rtdir-* dir, an address space the desktop session never
// occupies. Left alone they accumulate (inotify instances drain →
// 'Cannot initialize inotify' inside later webviews) and a leaked ripcut
// holds the singleton port so every later launch insta-exits.
// scope: 'all' wipes every rtdir-blessed process (run start: none of this
// run's helpers exist yet, and an earlier run's stale ones do); 'foreign'
// protects this run's own rtdirs — the mirror target lives on one of them
const reapLeftoverHelpers = (scope = 'foreign') => {
  const ownPrefix = path.join(WORK, 'rtdir-');
  let reaped = 0;
  for (const entry of fs.readdirSync('/proc')) {
    if (!/^\d+$/.test(entry)) continue;
    let environ = '';
    try {
      environ = fs.readFileSync(`/proc/${entry}/environ`, 'utf8');
    } catch {
      continue; // kernel threads and foreign-uid processes
    }
    const rtdir = (/(?:^|\0)XDG_RUNTIME_DIR=([^\0]*)/.exec(environ) ?? [])[1] ?? '';
    if (!/rtdir-(app|target)/.test(rtdir)) continue;
    if (scope !== 'all' && rtdir.startsWith(ownPrefix)) continue;
    try {
      process.kill(parseInt(entry, 10), 'SIGKILL');
      reaped += 1;
    } catch {}
  }
  if (reaped > 0) {
    console.error(`e2e: reaped ${reaped} leftover e2e-bus process(es) from earlier runs`);
  }
  return reaped;
};

// clear the singleton claim after process death: pgrep silence is not
// release — bind the port; if it stays held, escalate to SIGKILL and
// fail with the holder's identity rather than let the next startApp
// record a silent duplicate-launch exit several legs later
const awaitSingletonFree = async ({ timeoutMs = 10_000 } = {}) => {
  const freed = await pollUntil(async () => !(await singletonPortHeld()), { timeoutMs, intervalMs: 150 });
  if (freed) return true;
  spawnSync('/usr/bin/pkill', ['-9', '-f', APP]);
  const killed = await pollUntil(async () => !(await singletonPortHeld()), { timeoutMs: 5000, intervalMs: 150 });
  if (killed) {
    console.error(`e2e: singleton port stayed bound after TERM; SIGKILL released it`);
    return true;
  }
  const holder = (() => {
    for (const entry of fs.readdirSync('/proc')) {
      if (!/^\d+$/.test(entry)) continue;
      let cmdline = '';
      try {
        cmdline = fs.readFileSync(`/proc/${entry}/cmdline`, 'utf8').replace(/\0/g, ' ');
      } catch {
        continue;
      }
      if (cmdline.startsWith(APP)) return `${entry} (${cmdline.trim()})`;
    }
    return 'unknown pid';
  })();
  throw new Error(`singleton port ${INSTANCE_PORT} still held after kill by ${holder}`);
};

// the press recovery: the panel legs' keyboard channel is the webview's
// own liveness — when kicks cannot revive it, a fresh instance always
// accepts keys (observed across every failing CI run's later phases)
const panelKeyRestart = async () => {
  await killApp();
  await startApp(['--panel-open']);
  await waitPanelVisible(15_000);
};

// tier 2: when keys stay dead across app restarts, the wedge is attached
// to the display session, not the app (it survives killApp + relaunch:
// runs 53103633116, 53106968122) — recreate the display. Xvfb and the WM
// die, a fresh session comes up on the same display, the mirror target
// and the app relaunch, and the legs continue on a display that has only
// ever served working phases
const panelSessionRestart = async () => {
  console.error('e2e: panel keys dead across an app restart; recreating the display session');
  try {
    if (XVFB_PID !== null) {
      process.kill(XVFB_PID, 'SIGTERM');
    }
  } catch {}
  spawnSync('/usr/bin/pkill', ['-f', APP]);
  spawnSync('/usr/bin/pkill', ['-f', 'mirror-target']);
  reapLeftoverHelpers();
  // rotate to a fresh display: the old server's socket can outlive its
  // process by whole seconds on a loaded runner, and a takeover attempt
  // on the same number dies with "already in use" (run 53179063065).
  // a rotation also frees the wedge's session from every direction the
  // recreate is buying anyway
  const displayNum = parseInt(DISPLAY.slice(1), 10) || 99;
  DISPLAY = `:${(displayNum + 1) % 100}`;
  dns.env.DISPLAY = DISPLAY;
  console.error(`e2e: session recreated on display ${DISPLAY}`);
  await startXvfb();
  // the WM spawn startXvfb did died with the display: a fresh one takes
  // its place on the new session (E2E_WM parity kept)
  const wmBin = dns.env.E2E_WM || '/usr/bin/openbox';
  const wmArgs = dns.env.E2E_WM_ARGS ? dns.env.E2E_WM_ARGS.split(' ').filter(Boolean) : [];
  spawn(wmBin, wmArgs, { stdio: 'ignore', env: { ...dns.env, DISPLAY } }).unref();
  await pollUntil(() => {
    const r = spawnSync('/usr/bin/xprop', ['-root', '-notype', '_NET_SUPPORTING_WM_CHECK'], { encoding: 'utf8', env: { ...dns.env, DISPLAY } });
    return r.status === 0 && (r.stdout || '').includes('_NET_SUPPORTING_WM_CHECK');
  }, { timeoutMs: 10_000, intervalMs: 250 });
  await killApp();
  await startApp(['--panel-open']);
  await waitPanelVisible(20_000);
  await startTarget();
};

const killApp = async () => {  if (APP_PID !== null) {
    try {
      process.kill(APP_PID);
    } catch {}
    APP_PID = null;
  }
  // dbus-run-session's child ripcut may outlive its parent: kill by name
  // so a second launch never shares the store with a zombie
  spawnSync('/usr/bin/pkill', ['-f', APP]);
  // observable: the daemon and its child are actually gone
  await pollUntil(() => spawnSync('/usr/bin/pgrep', ['-f', APP], { encoding: 'utf8', timeout: 5000 }).status !== 0, { timeoutMs: 5000, intervalMs: 200 });
  await awaitSingletonFree();
  reapLeftoverHelpers();
};

// the previous app instance's receipt log, archived per phase: every
// startApp wipes the log, so a leg that fails after the next launch has
// no evidence left — the archive keeps every phase's receipts in the
// artifact (e2e-out/logs/ripcut-debug-<n>.log)
let archiveIndex = 0;
const archiveViewLog = () => {
  try {
    if (fs.existsSync(VIEW_LOG)) {
      fs.cpSync(VIEW_LOG, path.join(OUT, 'logs', `ripcut-debug-${archiveIndex++}.log`), { force: true });
    }
  } catch {}
  fs.rmSync(VIEW_LOG, { force: true });
};

const startApp = async (extraArgs = []) => {
  // pre-flight: a held singleton port here means the upcoming instance
  // would insta-exit via the app's own duplicate guard — reclaim the
  // port first, and fail loudly when it cannot be reclaimed
  if (await singletonPortHeld()) {
    console.error(`e2e: singleton port bound before launch; killing the holder`);
    spawnSync('/usr/bin/pkill', ['-f', APP]);
    await awaitSingletonFree({ timeoutMs: 5000 });
    reapLeftoverHelpers();
  }
  archiveViewLog();
  // no history wipe: the app is tested with the persistence state a
  // user's session carries across launches (B07/B40); the fresh profile
  // is the run setup's dedicated XDG tree, emptied once at run start
  const fd = fs.openSync(path.join(WORK, 'app-stdout.log'), 'a');
  // a session bus: the tray/StatusNotifier path wants D-Bus even on X11
  // setsid shell detach: apps spawned in node's process group die ~1s
  // after spawn (same reaping that killed an unsetsid'd Xvfb and the
  // xclip daemon) — the setsid'd class survives (proven: the Xvfb)
  const appRtdir = path.join(WORK, 'rtdir-app');
  // dbus refuses a runtime dir writable by others (040775 from a 002
  // umask): the mode is explicit, the runner's umask stays irrelevant
  fs.mkdirSync(appRtdir, { recursive: true, mode: 0o700 });
  fs.chmodSync(appRtdir, 0o700); // a leftover dir keeps its old mode
  // the proven-good spawn chain (runner runs green 2026-12-25 11:09):
  // a shell that appends stdout/stderr itself; dev args (--dictate-dev)
  // are adapter-built paths in the run's work dir, so the join is safe
  const devArgs = extraArgs.map((a) => a.replace(/[^A-Za-z0-9@%+=:,./-]/g, (c) => `\\${c}`)).join(' ');
  const child = spawn('/bin/sh', [
    '-c',
    `exec setsid env XDG_RUNTIME_DIR=${appRtdir} /usr/bin/dbus-run-session -- ${APP}${extraArgs.length > 0 ? ` ${devArgs}` : ''} >> ${path.join(WORK, 'app-stdout.log')} 2>&1`,
  ], { stdio: 'ignore', detached: true, env: { ...dns.env, XDG_RUNTIME_DIR: appRtdir } });
  APP_PID = child.pid;
  child.unref();
  const settingsReady = await pollUntil(() => {
    try {
      return fs.statSync(path.join(APP_CONFIG, 'settings.json')).size > 0;
    } catch {
      return false;
    }
  }, { timeoutMs: 20_000, intervalMs: 250 });
  if (!settingsReady) {
    const tail = fs.readFileSync(path.join(WORK, 'app-stdout.log'), 'utf8').trim().split('\n').slice(-5).join(' | ');
    throw new Error(`app never became ready (settings.json); tail: ${tail}`);
  }
  // settings.json exists from writeSettings, so it is not a readiness
  // receipt: the capture watcher's own first line is the one the early
  // scenarios rely on — a congested runner took ~2 min to get here
  const watcherReady = await pollUntil(
    () => fs.readFileSync(path.join(WORK, 'app-stdout.log'), 'utf8').includes('clipboard watcher online'),
    { timeoutMs: 240_000, intervalMs: 500 },
  );
  if (!watcherReady) {
    const tail = fs.readFileSync(path.join(WORK, 'app-stdout.log'), 'utf8').trim().split('\n').slice(-8).join(' | ');
    throw new Error(`app never came up (no 'clipboard watcher online' within 240 s); tail: ${tail}`);
  }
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

// app state-transition receipt poll (see macos.mjs — same contract)
const waitAppLogReceipt = (needle, timeoutMs = 4000) => {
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

const appVersionFromPackage = () => JSON.parse(fs.readFileSync(path.join(repoRoot, 'package.json'), 'utf8')).version;

const copyTapLog = () => {
  for (const f of ['app-stdout.log', 'dup-launch.log', 'store-read-failures.log']) {
    const p = path.join(WORK, f);
    if (fs.existsSync(p)) {
      fs.cpSync(p, path.join(OUT, 'logs', f), { force: true });
    }
  }
  if (fs.existsSync(VIEW_LOG)) {
    fs.cpSync(VIEW_LOG, path.join(OUT, 'logs', 'ripcut-debug.log'), { force: true });
  }
};

// ── display: Xvfb + openbox owned by the run ───────────────────────────
async function startXvfb() {
  // a pre-existing socket means another session owns the display: taking
  // it over would make every probe hit the wrong display
  const sock = `/tmp/.X11-unix/X${DISPLAY.slice(1)}`;
  if (fs.existsSync(sock)) {
    throw new Error(`display ${DISPLAY} already in use; pick another with E2E_DISPLAY`);
  }
  console.error(`e2e: linux adapter: display=${DISPLAY} sock-exists=${fs.existsSync(sock)} e2e_display_env=${dns.env.E2E_DISPLAY}`);
  const xvfbStderr = fs.openSync(path.join(OUT, 'logs', 'xvfb.log'), 'a');
  // detach through shell+setsid: Xvfb must live independent of node's
  // child reaping (node SIGTERMed a detached-unref'd child mid-run in CI
  // and locally; strace e2e9 attributed the kill to the node pid itself)
  const xvfb = spawn('/bin/sh', [
    '-c',
    `exec setsid /usr/bin/Xvfb ${DISPLAY} -screen 0 1280x800x24 2>>${path.join(OUT, 'logs', 'xvfb.log')}`,
  ], { stdio: 'ignore', detached: true });
  console.error(`e2e: linux adapter: xvfb wrapper pid ${xvfb.pid} (real server pid in /proc)`);
  const realPid = () => {
    try {
      return parseInt(fs.readFileSync(`/proc/${xvfb.pid}/task/${xvfb.pid}/children`, 'utf8').trim().split(' ')[0], 10);
    } catch {
      return null;
    }
  };

  xvfb.on('error', (e) => {
    console.error(`e2e: xvfb spawn error: ${e}`);
  });
  XVFB_PID = xvfb.pid;
  dns.on('exit', () => {
    try {
      if (XVFB_PID !== null) {
        process.kill(XVFB_PID); console.error(`e2e: KILL-XVFB from cleanup`); console.error(`e2e: KILL-XVFB from exit hook`);
      }
    } catch {}
    try {
      if (APP_PID !== null) {
        process.kill(APP_PID);
      }
    } catch {}
  });
  xvfb.unref();
  const up = await pollUntil(() => {
    const probe = xdotool(['getdisplaygeometry'], { loud: true });
    return probe.ok && probe.stdout.length > 0;
  }, { timeoutMs: 15_000, intervalMs: 250 });
  XVFB_PID = xvfb.pid === null || xvfb.pid === undefined ? null : realPid();
  if (up) {
    console.error(`e2e: linux adapter: xvfb up (wrapper ${xvfb.pid}, server ${XVFB_PID})`);
  }
  if (!up) {
    throw new Error('Xvfb did not come up');
  }
  // a real window manager so global key grabs, focus return and the
  // overlay behave as in real use. E2E_WM swaps in the nightly
  // DE-parity runner (gnome-shell under software rendering exercises
  // the DE clipboard/portal/WM-protocol layer openbox never starts);
  // E2E_WM_ARGS carries its argument words (dbus-run-session needs
  // its '--' separator)
  const wmBin = dns.env.E2E_WM || '/usr/bin/openbox';
  const wmArgs = dns.env.E2E_WM_ARGS ? dns.env.E2E_WM_ARGS.split(' ').filter(Boolean) : [];
  spawn(wmBin, wmArgs, { stdio: 'ignore', env: { ...dns.env, DISPLAY } }).unref();
  // observable: a window manager is advertising itself on the root window
  await pollUntil(() => {
    const r = spawnSync('/usr/bin/xprop', ['-root', '-notype', '_NET_SUPPORTING_WM_CHECK'], { encoding: 'utf8', env: { ...dns.env, DISPLAY } });
    return r.status === 0 && (r.stdout || '').includes('_NET_SUPPORTING_WM_CHECK');
  }, { timeoutMs: 10_000, intervalMs: 250 });
}

// ── dictation pill: chord injection + the pill window's real facts ────
// The dictate chord rides xdotool like every other key (hold: press D
// under the modifiers; release: all three up). The pill window is
// found by exact title so a future title change names itself in the
// fail detail instead of disappearing.
const DICTATE_V = { ctrl: 'ctrl', alt: 'alt', shift: 'shift', d: 'd' };

const dictateDown = () => {
  xdotool(['keydown', 'ctrl+shift']);
  xdotool(['keydown', 'd']);
};

const dictateUp = () => {
  xdotool(['keyup', 'd']);
  xdotool(['keyup', 'shift']);
  xdotool(['keyup', 'ctrl']);
};

// the resend chord (#198): Ctrl+Shift+R, the settings the dictation beats
// write — the press re-pastes the slot head, the release decides nothing.
// Replies returned so the leg's fail detail carries the injection facts.
const resendDown = () => {
  xdotool(['keydown', 'ctrl+shift']);
  return xdotool(['keydown', 'r']);
};

const resendUp = () => {
  xdotool(['keyup', 'r']);
  xdotool(['keyup', 'shift']);
  return xdotool(['keyup', 'ctrl']);
};

// release the chord's r+shift but keep Ctrl held: the app dispatches the
// resend while the keys are still down, and its delivery's Ctrl press
// racing a harness Ctrl keyup turned pastes into a typed literal 'v'.
// Only Ctrl stays held — the full chord held (the bezel leg) opens the
// bezel over the paste address, so r+shift leave before any hold.
const resendReleaseKeepCtrl = () => {
  xdotool(['keyup', 'r']);
  xdotool(['keyup', 'shift']);
  return { ok: true };
};

const pillWindowId = () => {
  const r = xdotool(['search', '--onlyvisible', '--name', '^RipCut Dictation$']);
  return r.stdout.split('\n').filter(Boolean)[0] || null;
};

const waitPillVisible = (timeoutMs = 10_000) =>
  pollUntil(() => pillWindowId() !== null, { timeoutMs, intervalMs: 250 });

const waitPillGone = (timeoutMs = 12_000) =>
  pollUntil(() => pillWindowId() === null, { timeoutMs, intervalMs: 250 });

const pillRect = () => {
  const id = pillWindowId();
  if (!id) return null;
  const geom = xdotool(['getwindowgeometry', '--shell', id]).stdout;
  const kv = Object.fromEntries(geom.split('\n').map((l) => l.split('=')).filter((p) => p.length === 2));
  return {
    x: parseInt(kv.X ?? '0', 10),
    y: parseInt(kv.Y ?? '0', 10),
    w: parseInt(kv.WIDTH ?? '0', 10),
    h: parseInt(kv.HEIGHT ?? '0', 10),
  };
};

const pillClick = async (frac) => {
  const rect = pillRect();
  if (!rect) return false;
  const x = rect.x + Math.round(rect.w * frac);
  const y = rect.y + Math.round(rect.h / 2);
  // --sync pins the move before the click: a raced move would click at
  // the pill's old position and the leg would read a miss as slow
  // interactivity (the fixed sleep this replaces was that race's guard)
  xdotool(['mousemove', '--sync', `${x}`, `${y}`]);
  xdotool(['click', '1']);
  return true;
};

const pillDrag = async (dx) => {
  const rect = pillRect();
  if (!rect) return 0;
  const startX = rect.x + Math.round(rect.w * 0.4);
  const y = rect.y + Math.round(rect.h / 2);
  xdotool(['mousemove', '--sync', `${startX}`, `${y}`]);
  xdotool(['mousedown', '1']);
  for (let step = 1; step <= 8; step++) {
    xdotool(['mousemove', '--sync', `${startX + Math.round((dx / 8) * step)}`, `${y}`]);
    await sleep(40);
  }
  xdotool(['mouseup', '1']);
  await sleep(300);
  const after = pillRect();
  return after ? after.x - rect.x : 0;
};


// ── panel window (ticket #200) ────────────────────────────────────────

const panelWindowId = () => {
  const r = xdotool(['search', '--onlyvisible', '--name', '^RipCut Dictation History$']);
  return r.stdout.split('\n').filter(Boolean)[0] || null;
};

const waitPanelVisible = (timeoutMs = 15_000) =>
  pollUntil(() => panelWindowId() !== null, { timeoutMs, intervalMs: 250 });

const panelRect = () => {
  const id = panelWindowId();
  if (!id) return null;
  const geom = xdotool(['getwindowgeometry', '--shell', id]).stdout;
  const kv = Object.fromEntries(geom.split('\n').map((l) => l.split('=')).filter((p) => p.length === 2));
  return {
    x: parseInt(kv.X ?? '0', 10),
    y: parseInt(kv.Y ?? '0', 10),
    w: parseInt(kv.WIDTH ?? '0', 10),
    h: parseInt(kv.HEIGHT ?? '0', 10),
  };
};

// focus the panel window for the keyboard routes: activate + one click on
// the title area (no control there), so the following key beats land in
// the panel webview even if another window took focus meanwhile.
// kick: after a dead press attempt, WM activation alone is not enough —
// the top-level window can verify as active while the WebKitGTK widget
// inside never (re)grabbed keyboard, so the keys die silently. A click
// into the panel body's empty lower region is the widget-focus gesture a
// real user makes; the list's rows sit at the top, so the bottom margin
// is inert (a row click would move the selection).
const panelFocus = async (kick = false) => {
  const id = panelWindowId();
  if (!id) return false;
  // activate only: a titlebar click arms the WM's move state and swallows
  // the synthetic key that follows (measured on this Xvfb/openbox pair)
  xdotool(['windowactivate', id], { loud: true });
  // verify the activation took: a recurring press failure needs facts —
  // name the window that actually holds focus when it is not the panel
  const active = xdotool(['getactivewindow']).stdout.split('\n').filter(Boolean)[0] || 'none';
  if (active !== id) {
    const name = xdotool(['getwindowname', active], { loud: true }).stdout.trim();
    console.error(`e2e: panel focus: active window '${name}' (${active}) is not the panel (${id})`);
    return false;
  }
  if (kick) {
    xdotool(['windowfocus', id], { loud: true });
    const rect = panelRect();
    if (rect && rect.w > 0 && rect.h > 60) {
      // XTEST at the real pointer: `click --window` rides XSendEvent, and
      // GTK webviews ignore synthetic sends (the same facts panelKey
      // documents) — the kick's original click never landed, which is
      // why kicks failed exactly like dead presses. Each kick then names
      // the window under the pointer: when the bottom margin is overlaid
      // (pill, bezel), that line reads the thief instead of leaving the
      // press failure unexplained
      xdotool(['mousemove', '--sync', String(rect.x + Math.floor(rect.w / 2)), String(rect.y + rect.h - 25)]);
      xdotool(['click', '1'], { loud: true });
      const loc = xdotool(['getmouselocation', '--shell']).stdout;
      const wid = (loc.split('\n').find((l) => l.startsWith('WINDOW=')) || '').split('=')[1];
      if (wid !== undefined && wid !== id) {
        console.error(`e2e: panel kick: pointer click landed on ${xdotool(['getwindowname', wid], { loud: true }).stdout.trim() || wid} (${wid}), not the panel (${id})`);
      }
    }
    // X-LEVEL input focus vs the WM's active window: XTEST keys go where
    // getwindowfocus points, and getactivewindow can read the panel while
    // the core focus sits on another (even unmapped) RipCut window — a
    // divergence getactivewindow can never expose
    const focused = xdotool(['getwindowfocus']).stdout.split('\n').filter(Boolean)[0] || 'none';
    if (focused !== id) {
      const name = xdotool(['getwindowname', focused], { loud: true }).stdout.trim() || '(unnamed)';
      console.error(`e2e: panel focus: x-input-focus reads ${name} (${focused}), not the panel (${id})`);
    }
  }
  return true;
};

// a key gesture into the focused panel webview. XTEST only: real keys to
// the focused window (--window rides XSendEvent, which GTK webviews
// ignore — plain keysym injection is the channel a green run's panel
// presses ride)
const panelKey = (key) => {
  xdotool(['key', key], { loud: true });
};

const pillDump = () => {
  const all = xdotool(['search', '--all', '--name', 'RipCut']).stdout.replace(/\n/g, ' ');
  const vis = xdotool(['search', '--onlyvisible', '--name', 'RipCut']).stdout.replace(/\n/g, ' ');
  return `all=[${all}] visible=[${vis}]`;
};


// the dictate chord + hold mode land in settings.json — the written
// file is the registration's source, so the app restarts below
const setDictationSettings = async () => {
  const settingsPath = path.join(APP_CONFIG, 'settings.json');
  let settings = {};
  try {
    settings = JSON.parse(fs.readFileSync(settingsPath, 'utf8'));
  } catch {}
  settings.hotkey_dictate = 'Ctrl+Shift+D';
  settings.hotkey_resend = 'Ctrl+Shift+R';
  settings.dictation_trigger_mode = 'hold';
  fs.writeFileSync(settingsPath, `${JSON.stringify(settings, null, 1)}\n`);
  // restart the app so the chord re-registers with the new binding
  await killApp();
  await startApp();
};

// ── lifecycle entry ───────────────────────────────────────────────────

export async function run(ctx) {
  repoRoot = ctx.repoRoot;
  // capture divergence evidence: the in-process clipboard reader stops
  // serving new content after an ownership exchange on some runners
  // (#220); the per-poll diagnostic logs the plugin-vs-fresh-reader split
  dns.env.RIPCUT_CAPTURE_DEBUG = '1';
  scriptDir = path.join(repoRoot, 'scripts/e2e');
  WORK = ctx.workDir;
  OUT = ctx.outDir;
  store = ctx.store;
  // the app under test: the installed bundle (deb/AppImage), resolved and
  // installed here — not the dev binary
  APP = await resolveInstalledApp();
  DISPLAY = dns.env.E2E_DISPLAY || ':99';
  dns.env.DISPLAY = DISPLAY;
  APP_DATA = path.join(WORK, 'xdg/data/app.ripcut.desktop');
  APP_CONFIG = path.join(WORK, 'xdg/config/app.ripcut.desktop');
  dns.env.XDG_DATA_HOME = path.join(WORK, 'xdg/data');
  dns.env.XDG_CONFIG_HOME = path.join(WORK, 'xdg/config');
  // the app writes its store under the sandboxed XDG dirs, so the store
  // reader must follow (run.mjs built one against the ambient XDG)
  ctx.store = new Store(path.join(APP_DATA, 'stores.json'));
  VIEW_LOG = path.join(APP_DATA, 'ripcut-debug.log');
  dns.env.RIPCUT_STORE_KEY = dns.env.RIPCUT_STORE_KEY || (await sh('/usr/bin/openssl', ['rand', '-base64', '32'], { must: true }));
  console.error(`e2e: linux adapter: store key length=${(dns.env.RIPCUT_STORE_KEY || '').length} xdg=${dns.env.XDG_DATA_HOME}`);
  fs.writeFileSync(path.join(WORK, 'adapter-env.json'), JSON.stringify({ DISPLAY: dns.env.DISPLAY, XDG: [dns.env.XDG_DATA_HOME, dns.env.XDG_CONFIG_HOME], KEY_LEN: (dns.env.RIPCUT_STORE_KEY || '').length, KEYS: Object.keys(dns.env).sort() }, null, 1));

  // leftover sweep: a previous run's app may still hold the singleton
  // port (its 'duplicate launch exits' would insta-kill this run's app)
  spawnSync('/usr/bin/pkill', ['-f', APP]);
  spawnSync('/usr/bin/pkill', ['-f', path.join(repoRoot, 'src-tauri/target/release/mirror-target')]);
  reapLeftoverHelpers('all');
  await awaitSingletonFree({ timeoutMs: 10_000 });
  fs.chmodSync(APP, 0o755);
  for (const need of ['node', 'openssl', 'Xvfb', 'xdotool', 'xclip', 'openbox', 'import', 'convert', 'python3', 'dbus-run-session']) {
    const probe = spawnSync('/usr/bin/env', [need, '--version'], { encoding: 'utf8' });
    if (need.startsWith('/') || need[0] === need[0].toUpperCase()) {
      // paths and capitalized X tools may not be env-probeable; skip
      continue;
    }
    if (probe.status !== 0 && need !== 'Xvfb') {
      // Xvfb has no --version; the startXvfb readiness probe covers it
      if (['import', 'convert'].includes(need)) continue;
    }
  }
  fs.rmSync(path.join(WORK, 'xdg'), { recursive: true, force: true });
  fs.mkdirSync(APP_DATA, { recursive: true });
  fs.mkdirSync(APP_CONFIG, { recursive: true });

  try {
    await startXvfb();
    writeSettings(5, true);
    await startTarget();
    // a clipboard seed before the first app instance: the CI linux runner
    // takes its first capture only when the pasteboard already has an
    // owner when the watcher comes online (windows does the same seed;
    // bare Xvfb leaves the clipboard ownerless and the instance's poller
    // read "not available" for its whole life)
    clipWrite(`e2e-startup-seed-${dns.pid}`);
    await startApp();
    // the first instance's capture poller stalls on today's runners: it
    // captured the boot seed once, then read nothing for the whole
    // instance (owner changes went unseen), while every later instance
    // captured immediately. The readiness check therefore proves the
    // property the scenarios need — TWO successive seeds (an owner
    // change) must both reach the store — and restarts once on a miss.
    // A second dead instance is a real failure worth failing the run on.
    const dead = async (front) => console.error(`e2e: capture poller stalled on the first instance (front='${front}'); restarting once`);
    const seedA = `e2e-readiness-${dns.pid}`;
    clipWrite(seedA);
    let okA = await pollUntil(() => ctx.store.frontText() === seedA, { timeoutMs: 20_000, intervalMs: 300 });
    if (!okA) {
      dead(ctx.store.frontText());
      await killApp();
      clipWrite(seedA);
      await startApp();
      okA = await pollUntil(() => ctx.store.frontText() === seedA, { timeoutMs: 30_000, intervalMs: 300 });
      if (!okA) {
        throw new Error(`capture poller dead after restart (front='${ctx.store.frontText()}')`);
      }
    }
    clipWrite(`e2e-readiness2-${dns.pid}`);
    let okB = await pollUntil(() => ctx.store.frontText() === `e2e-readiness2-${dns.pid}`, { timeoutMs: 20_000, intervalMs: 300 });
    if (!okB) {
      dead(ctx.store.frontText());
      await killApp();
      clipWrite(`e2e-readiness2-${dns.pid}`);
      await startApp();
      okB = await pollUntil(() => ctx.store.frontText() === `e2e-readiness2-${dns.pid}`, { timeoutMs: 30_000, intervalMs: 300 });
      if (!okB) {
        throw new Error(`capture poller owner-blind after restart (front='${ctx.store.frontText()}')`);
      }
    }
    ctx.os = api;
    ctx.os.store = ctx.store; // late-bound store (api snapshots at load)
    // late-bound: api was built at module load, before the Store existed —
    // ctx owns the live one (linux runs it under the sandboxed XDG dirs)
    ctx.os.store = ctx.store;
    ctx.profile = { readbackMatcher: 'endsWith' };
    const linux = await import('./linux-scenarios.mjs');
    return linux.runLinux(ctx);
  } finally {
    try {
      if (APP_PID !== null) {
        process.kill(APP_PID);
      }
    } catch {}
    spawnSync('/usr/bin/pkill', ['-f', APP]);
    try {
      if (XVFB_PID !== null) {
        process.kill(XVFB_PID);
      }
    } catch {}
  }
}

const api = {
  clipWrite,
  clipRead: () => clipRead(),
  clipWritePng,
  store,
  appPath: () => APP,
  appDataDir: () => APP_DATA,
  // the app reads settings.json from the XDG CONFIG dir on linux
  settingsPath: () => path.join(APP_CONFIG, 'settings.json'),
  // the dictation store rides the data dir (settings::dictations_path)
  dictationsPath: () => path.join(APP_DATA, 'dictations.json'),
  appVersionFromPackage,
  lastViewLine,
  viewLogLength,
  viewLineAfter,
  viewLogContains,
  viewLogPath: () => VIEW_LOG,
  appStdoutPath: () => path.join(WORK, 'app-stdout.log'),
  ripgrepCount,
  copyTapLog,
  readTarget,
  waitTargetText,
  focusTarget,
  activeWindowName,
  resetTarget,
  chordOpen,
  chordRelease,
  tapEscape: () => xdotool(['key', 'Escape']),
  bezelVisibleNow,
  clipboardConcealMarkers: async () => null, // linux carries no pasteboard privacy formats
  waitAppLogReceipt,
  keyBeat: (key) => xdotool(['key', key], { loud: true }),
  typeBeat: (text) => xdotool(['type', '--delay', '80', '--', text], { loud: true }),
  bezelVisibleNow,
  waitBezelVisible,
  waitBezelGone,
  shot,
  killApp,
  startApp,
  writeSettings,
  dictateDown,
  dictateUp,
  resendDown,
  resendUp,
  resendReleaseKeepCtrl,
  waitPanelVisible,
  panelRect,
  panelFocus,
  panelKeyRestart,
  panelSessionRestart,
  panelKey,
  waitPillVisible,
  waitPillGone,
  pillRect,
  pillClick,
  pillDrag,
  pillDump,
  setDictationSettings,
};
