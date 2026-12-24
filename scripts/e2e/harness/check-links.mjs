// check-links.mjs — static wiring check for the e2e harness: catches
// adapter↔scenario contract breaks (missing exports, ctx surface gaps,
// late-binding drops) at commit time, before a CI slot burns on them.
// Run: node scripts/e2e/harness/check-links.mjs
import fs from 'node:fs';
import path from 'node:path';
import url from 'node:url';

const here = path.dirname(url.fileURLToPath(import.meta.url));
const read = (p) => fs.readFileSync(path.join(here, p), 'utf8');
let failures = 0;
const fail = (msg) => {
  failures += 1;
  console.error(`e2e: WIRING: ${msg}`);
};

// every flow module, one directory level apart
const files = {
  scenarios: read('../scenarios.mjs'),
  macos: read('os/macos.mjs'),
  linux: read('os/linux.mjs'),
  windows: read('os/windows.mjs'),
  linuxFlows: read('os/linux-scenarios.mjs'),
  windowsFlows: read('os/windows-scenarios.mjs'),
};

// 1. each adapter exposes run(ctx) and binds ctx.os to its api surface
for (const os of ['macos', 'linux', 'windows']) {
  const a = files[os];
  if (!/export async function run\(/.test(a)) {
    fail(`${os}.mjs is missing export async function run(ctx)`);
  }
  if (!/ctx\.os\s*=\s*api/.test(a)) {
    fail(`${os}.mjs never assigns ctx.os = api (scenarios would run against the OS-name string)`);
  }
}

// 2. the flow entrypoints exist
for (const name of ['runMac', 'runLinux', 'runWindows']) {
  const all = files.scenarios + files.linuxFlows + files.windowsFlows;
  if (!new RegExp(`export (async )?function ${name}\\b`).test(all)) {
    fail(`${name} is missing its export in the flow modules`);
  }
}

// 3. each flow entrypoint late-binds ctx.os.store = ctx.store (the api
//    object snapshots store at module load, before a Store exists)
const entries = [
  ['macos', files.scenarios, 'runMac'],
  ['linux', files.linuxFlows, 'runLinux'],
  ['windows', files.windowsFlows, 'runWindows'],
];
for (const [os, flow, entry] of entries) {
  // the late-bind may live in the adapter run() right after ctx.os = api
  // or inside the flow entrypoint — either satisfies the contract
  const adapter = files[os];
  const idx = adapter.indexOf('ctx.os = api');
  const boundAdapter = /ctx\.os\.store\s*=\s*ctx\.store/.test(adapter.slice(idx, idx + 400));
  const start = flow.indexOf(`function ${entry}`);
  const boundFlow = start !== -1 && /ctx\.os\.store\s*=\s*ctx\.store/.test(flow.slice(start, start + 3000));
  if (!boundAdapter && !boundFlow) {
    fail(`${os}: ${entry} has no late-bound ctx.os.store = ctx.store (capture would read an undefined store)`);
  }
}

// 4. every ctx.os destructure in the flow modules names a real api member
//    of its adapter or a static export of it
for (const [os, flow] of [['macos', files.scenarios], ['linux', files.linuxFlows], ['windows', files.windowsFlows]]) {
  const adapter = files[os];
  const idx = adapter.indexOf('const api = {');
  const block = adapter.slice(idx, adapter.indexOf('};', idx));
  const surface = new Set([
    ...block.matchAll(/([a-zA-Z0-9_]+)(?::|,|\s*$)/gm).map((m) => m[1]),
    ...adapter.matchAll(/export (?:async function|function|const) ([a-zA-Z0-9_]+)/g).map((m) => m[1]),
  ]);
  for (const m of flow.matchAll(/const \{([^}]+)\}\s*=\s*ctx\.os/g)) {
    for (const name of m[1].split(',').map((x) => x.trim().split('=')[0]).filter((x) => /^[a-z]/i.test(x))) {
      if (!surface.has(name)) {
        fail(`${os} flow destructures ctx.os.${name} — not in the ${os} api surface`);
      }
    }
  }
}

if (failures > 0) {
  console.error(`e2e: WIRING: ${failures} broken link(s)`);
  process.exit(1);
}
console.log('e2e: WIRING: ok');
