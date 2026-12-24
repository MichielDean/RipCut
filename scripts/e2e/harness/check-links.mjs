// check-links.mjs — static wiring check for the e2e harness: catches
// adapter↔scenario contract breaks (missing exports, ctx surface gaps,
// late-binding drops) at commit time, before a CI slot burns on them.
// Undefined identifiers are ESLint's job (no-undef in eslint.config.mjs).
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
  if (!/export async function run\(/.test(a)) fail(`${os}.mjs is missing export async function run(ctx)`);
  if (!/ctx\.os\s*=\s*api/.test(a)) fail(`${os}.mjs never assigns ctx.os = api`);
}

// 2. the flow entrypoints exist
const all = files.scenarios + files.linuxFlows + files.windowsFlows;
for (const name of ['runMac', 'runLinux', 'runWindows']) {
  if (!new RegExp(`export (async )?function ${name}\\b`).test(all)) fail(`${name} is missing its export`);
}

// 3. each flow entrypoint late-binds ctx.os.store = ctx.store either
//    in the adapter right after ctx.os = api or inside the entrypoint
for (const [os, flow, entry] of [['macos', files.scenarios, 'runMac'], ['linux', files.linuxFlows, 'runLinux'], ['windows', files.windowsFlows, 'runWindows']]) {
  const a = files[os];
  const i = a.indexOf('ctx.os = api');
  const inAdapter = /ctx\.os\.store\s*=\s*ctx\.store/.test(a.slice(i, i + 400));
  const s = flow.indexOf(`function ${entry}`);
  const inFlow = s !== -1 && /ctx\.os\.store\s*=\s*ctx\.store/.test(flow.slice(s, s + 3000));
  if (!inAdapter && !inFlow) fail(`${os}: no late-bound ctx.os.store = ctx.store (capture would read an undefined store)`);
}

// 4. every ctx.os destructure in the flow modules names a real api member
//    of its adapter or a static export of it
for (const [os, flow] of [['macos', files.scenarios], ['linux', files.linuxFlows], ['windows', files.windowsFlows]]) {
  const a = files[os];
  const i = a.indexOf('const api = {');
  const block = a.slice(i, a.indexOf('};', i));
  const surface = new Set([
    ...block.matchAll(/^\s*([a-zA-Z0-9_]+)(?::|,|$)/gm).flatMap((m) => [m[1]]),
    ...a.matchAll(/export (?:async function|function|const) ([a-zA-Z0-9_]+)/g).map((m) => m[1]),
  ]);
  for (const m of flow.matchAll(/const \{([^}]+)\}\s*=\s*ctx\.os/g)) {
    for (const name of m[1].split(',').map((x) => x.trim().split(/[=\s]/)[0]).filter((x) => /^[a-z]/i.test(x))) {
      if (!surface.has(name)) fail(`${os} flow destructures ctx.os.${name} — missing from the ${os} api surface`);
    }
  }
}

if (failures > 0) {
  console.error(`e2e: WIRING: ${failures} broken link(s)`);
  process.exit(1);
}
console.log('e2e: WIRING: ok');
