// run.mjs — the unified e2e driver: one entrypoint, per-OS adapters.
// Usage: node scripts/e2e/harness/run.mjs macos|linux|windows
//
// Ownership: this module owns env setup (store key, OUT dirs), the report,
// app and paste-target lifecycle, and scenario order. OS modules own
// everything OS-native: TCC/injection/focus/pasteboard/screenshots. The
// suite exits non-zero on any failing scenario.

import crypto from 'node:crypto';
import dns from 'node:process';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { Report } from './lib/report.mjs';
import { Store } from './lib/store.mjs';

const usage = () => {
  console.error('usage: node run.mjs macos|linux|windows');
  process.exit(2);
};
// osName: 'linux-wayland' is the Wayland fallback rig (issue #202): a
// headless sway session replaces Xvfb and the same scenarios run with
// portal-fallback + button-trigger receipts in place of the X11 grabs.
const osName = process.argv[2];
if (!['macos', 'linux', 'windows', 'linux-wayland'].includes(osName)) usage();

const repoRoot = path.resolve(import.meta.dirname, '../../..');
const outDir = dns.env.E2E_OUT || path.join(repoRoot, 'e2e-out');
// the xdg-document-portal fuse mounts a doc dir inside each runtime dir;
// a fresh work dir under it makes rmSync EBUSY — an eager unmount keeps
// consecutive local runs alive (CI's fresh workspace never holds one)
try {
  fs.readdirSync(path.join(outDir, 'work')).forEach((entry) => {
    const doc = path.join(outDir, 'work', entry, 'doc');
    try {
      fs.accessSync(doc);
      spawnSync('fusermount3', ['-u', doc], { stdio: 'ignore' });
    } catch {
      // no doc dir here — nothing to unmount
    }
  });
} catch {
  // no previous work dir — nothing to unmount
}
fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(path.join(outDir, 'work'), { recursive: true });
fs.mkdirSync(path.join(outDir, 'logs'), { recursive: true });

// the run's store key: the app fully encrypts stores.json with it and
// every harness read decrypts with the same value
dns.env.RIPCUT_STORE_KEY = dns.env.RIPCUT_STORE_KEY || crypto.randomBytes(32).toString('base64');

const report = new Report({ outDir, os: osName });

// per-OS adapter: loads harness/os/<os>.mjs and calls run(ctx)
const adapter = await import(`./os/${osName}.mjs`);

const ctx = {
  os: osName,
  repoRoot,
  outDir,
  workDir: path.join(outDir, 'work'),
  outDir,
  report,
  store: new Store(path.join(
    osName === 'macos'
      ? `${dns.env.HOME}/Library/Application Support/app.ripcut.desktop`
      : osName === 'windows'
        ? `${dns.env.APPDATA}/app.ripcut.desktop`
        : `${dns.env.XDG_DATA_HOME || `${dns.env.HOME}/.local/share`}/app.ripcut.desktop`,
    'stores.json',
  )),
  record: report.record.bind(report),
};

let exitCode = 0;
try {
  exitCode = await adapter.run(ctx);
} catch (e) {
  console.error(`e2e: harness error: ${e.stack || e}`);
  exitCode = 2;
}
process.exit(exitCode === 0 && !report.failed ? 0 : 1);
