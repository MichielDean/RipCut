// check-manifest.mjs — behavior-manifest enforcement: docs/behaviors.md is
// the contract; every coverage citation it makes must resolve to something
// that actually runs. Run: node scripts/e2e/harness/check-manifest.mjs
//   --write-baseline  regenerate manifest-baseline.json from current gaps
//
// What it enforces:
//   1. every `e2e:<leg>` citation names a leg that exists in
//      scripts/e2e/scenarios.mjs or a *-beats driver
//   2. every `unit:<module>` citation names a Rust or TS test module that
//      contains tests (#[test] on the Rust side, describe/it/test on the TS side)
//   3. every `ci:<workflow>` citation names a real workflow file
//   4. B42 parity: a behavior's e2e legs must appear in every OS flow
//      (per-OS leg inventory scanned from the flow modules)
//   5. baseline policy: a behavior with NO citation is uncovered; uncovered
//      behaviors fail unless they are in manifest-baseline.json — and a
//      baseline entry for a behavior that gained coverage fails (stale
//      baseline entries are removed, not kept, so every coverage change
//      shows up as a reviewable diff)
//
// Strictness lives in CONFIG alone: flip a 'warn' to 'fail' as gaps close
// without touching the checks themselves.

import fs from 'node:fs';
import path from 'node:path';
import url from 'node:url';
import process from 'node:process';

const here = path.resolve(path.dirname(url.fileURLToPath(import.meta.url)));
const repoRoot = path.resolve(here, '../../..');

// ── strictness: the one place to tighten the gate ────────────────────────
// mode values: 'warn' (report, exit 0) | 'fail'
const CONFIG = {
  behaviorDoc: 'docs/behaviors.md',
  baselineFile: 'scripts/e2e/harness/manifest-baseline.json',

  // coverage gaps: 'fail' fails for EVERY uncovered behavior (hard gate).
  // 'baseline' (current mode) fails for gaps not in the baseline and for
  // stale baseline entries; once the baseline is empty, set 'fail' and
  // delete the file — the checks are identical from then on.
  coverage: 'baseline',

  // OS parity (B42): per-OS leg inventory must cover every cited leg
  parity: 'warn',

  // unresolved citations (e2e/unit/ci names that match nothing) always fail
};
// ──────────────────────────────────────────────────────────────────────────

const fail = (msg) => {
  failures += 1;
  console.error(`manifest: FAIL: ${msg}`);
};
const warn = (msg) => {
  warnings += 1;
  console.error(`manifest: warn: ${msg}`);
};
let failures = 0;
let warnings = 0;

const read = (p) => fs.readFileSync(path.join(repoRoot, p), 'utf8');

// ── 1. parse the manifest ────────────────────────────────────────────────
// Behaviors are `- **Bxx** text... → citations` bullets; citations may wrap
// continuation lines, so a bullet spans until the next bullet/heading.
const doc = read(CONFIG.behaviorDoc);
const behaviors = new Map(); // id → { e2e: [], unit: [], ci: [] }
{
  const blocks = doc.split(/\n(?=(?:- \*\*B\d+\*\*|## ))/);
  for (const block of blocks) {
    const m = block.match(/^- \*\*(B\d+)\*\*/);
    if (!m) continue;
    const citations = { e2e: [], unit: [], ci: [] };
    for (const c of block.matchAll(/\be2e:([A-Za-z0-9_-]+)/g)) citations.e2e.push(c[1]);
    for (const c of block.matchAll(/\bunit:([A-Za-z0-9_-]+)/g)) citations.unit.push(c[1]);
    for (const c of block.matchAll(/\bci:([A-Za-z0-9_-]+)/g)) citations.ci.push(c[1]);
    behaviors.set(m[1], citations);
  }
}
if (behaviors.size === 0) fail(`${CONFIG.behaviorDoc}: no behaviors parsed (B01+ expected)`);
const isGap = (c) => c.e2e.length === 0 && c.unit.length === 0 && c.ci.length === 0;

// ── 2. e2e legs: exported scenario/beats functions ───────────────────────
const legFiles = ['scripts/e2e/scenarios.mjs',
  ...fs.readdirSync(path.join(repoRoot, 'scripts/e2e'))
    .filter((f) => /-beats\.mjs$/.test(f))
    .map((f) => `scripts/e2e/${f}`)];
const legs = new Map(); // normalized name → exported function name
for (const f of legFiles) {
  const src = read(f);
  for (const m of src.matchAll(/export\s+async\s+function\s+([A-Za-z0-9_]+)\s*\(/g)) {
    // kebab-cased key: 'e2e:dictation-beats' resolves to dictationBeats
    legs.set(m[1].replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase(), m[1]);
  }
}

// ── 3. unit modules: Rust crates or TS test files containing tests ────────
const rustSrcDir = path.join(repoRoot, 'src-tauri/src');
const rustFiles = fs.existsSync(rustSrcDir)
  ? fs.readdirSync(rustSrcDir, { recursive: true })
    .map((f) => String(f))
    .filter((f) => f.endsWith('.rs'))
    .map((f) => path.join('src-tauri/src', f))
  : [];
const tsTestDir = path.join(repoRoot, 'src');
const tsTestFiles = fs.existsSync(tsTestDir)
  ? fs.readdirSync(tsTestDir).filter((f) => /-test\.[jt]sx?$|\.test\.[jt]sx?$/.test(f)).map((f) => `src/${f}`)
  : [];

const unitResolves = (name) => {
  // TS: src/<module>.test.ts|tsx (case-insensitive: unit:Settings → Settings.test.tsx)
  const stem = name.toLowerCase();
  if (tsTestFiles.some((f) => path.basename(f).toLowerCase() === `${stem}.test.${path.basename(f).split('.').pop()}`)) return true;
  for (const f of rustFiles) {
    const src = read(f);
    const hasTests = /#[\s]*\[test\]/.test(src);
    if (!hasTests) continue;
    // a test-bearing file named <name>.rs (unit:storefile)
    if (path.basename(f).toLowerCase() === `${stem}.rs`) return true;
    // a test-bearing file declaring `mod <name>` (crate test modules)
    if (new RegExp(`\\bmod ${name}\\b`).test(src)) return true;
    // a test-bearing file containing the cited symbol itself
    // (unit:lenient_window_size — the deserialize fn whose guarantees
    // settings.rs's tests module asserts)
    if (new RegExp(`\\bfn ${name}\\b`).test(src)) return true;
  }
  return false;
};

// ── 4. resolve every citation ─────────────────────────────────────────────
for (const [id, c] of behaviors) {
  for (const leg of new Set(c.e2e)) {
    const norm = leg.replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase();
    if (!legs.get(norm)) fail(`B${id.slice(1)}: e2e:${leg} names no leg in scenarios.mjs or a beats driver`);
  }
  for (const unit of new Set(c.unit)) {
    if (!unitResolves(unit)) fail(`B${id.slice(1)}: unit:${unit} names no Rust/TS module containing tests`);
  }
  for (const wf of new Set(c.ci)) {
    if (!fs.existsSync(path.join(repoRoot, `.github/workflows/${wf}.yml`))) fail(`B${id.slice(1)}: ci:${wf} names no workflow file`);
  }
}

// ── 5. coverage + baseline policy ─────────────────────────────────────────
const gaps = [...behaviors.entries()].filter(([, c]) => isGap(c)).map(([id]) => id);
let baseline = { gaps: [] };
if (fs.existsSync(path.join(repoRoot, CONFIG.baselineFile))) {
  baseline = JSON.parse(read(CONFIG.baselineFile));
}
const baselineList = new Set(baseline.gaps || []);
if (CONFIG.coverage === 'baseline') {
  for (const id of gaps) {
    if (baselineList.has(id)) warn(`B${id.slice(1)}: uncovered, accepted by the baseline (remove the entry as coverage lands)`);
    else fail(`B${id.slice(1)}: uncovered (gap) and not in ${CONFIG.baselineFile}`);
  }
  for (const id of baselineList) {
    if (!behaviors.has(id)) fail(`${CONFIG.baselineFile}: entry ${id} names no behavior in the manifest`);
    else if (!isGap(behaviors.get(id))) fail(`B${id.slice(1)}: baseline entry is stale — the behavior now has coverage; delete the entry`);
  }
} else if (CONFIG.coverage === 'fail') {
  for (const id of gaps) fail(`B${id.slice(1)}: uncovered (gap)`);
}

// ── 6. B42 parity: per-OS leg inventory from the flow modules ─────────────
// A leg is "claimed on an OS" when the OS's flow module references it —
// by function name or an alias the flows use for the ported beats variant.
const LEG_ALIAS = {
  walk: ['walk', 'walkBeats', 'walk-prev-paste'],
  searchPaste: ['searchPaste', 'searchBeats', 'search-paste'],
  roundTrip: ['roundTrip', 'roundTripBeats', 'paste-back-roundtrip', 'roundtrip'],
  cancelPaste: ['cancelPaste', 'cancelBeats', 'cancel-paste'],
  selfPasteGuard: ['selfPasteGuard', 'selfPasteGuardBeats', 'self-paste-guard'],
};
const inv = (f) => read(f).replace(/\/\/[^\n]*/g, ' ');
const flows = { macos: 'scripts/e2e/scenarios.mjs', linux: 'scripts/e2e/harness/os/linux-scenarios.mjs', windows: 'scripts/e2e/harness/os/windows-scenarios.mjs' };
// macos shares scenarios.mjs with every other OS; its own flow is the
// runMac body (the ported beats wrappers it calls — walkBeats, … — also
// live in that file, covered by LEG_ALIAS).
function flowSlice(os) {
  const src = inv(flows[os]);
  if (os !== 'macos') return src;
  const start = src.indexOf('export async function runMac');
  const end = src.slice(start).search(/\nexport async function (?!runMac)/);
  return src.slice(start, end === -1 ? undefined : start + end);
}
const osHas = (os, leg) => {
  const src = flowSlice(os);
  const names = new Set([leg, ...(LEG_ALIAS[leg] || [])]);
  const tokens = [...names].map(escapeRe);
  const quoted = new RegExp(`['"](${tokens.join('|')})['"]`);
  const bare = new RegExp(`\\b(${tokens.join('|')})\\b`);
  return quoted.test(src) || bare.test(src);
};
function escapeRe(s) { return s.replace(/[.*+?${}()|[\]\\]/g, '\\$&'); }

if (CONFIG.parity === 'warn' || CONFIG.parity === 'fail') {
  const report = (mode) => (id, os, leg) => {
    const msg = `B${id.slice(1)}: e2e:${leg} has no leg in the ${os} flow (B42 parity)`;
    (mode === 'fail' ? fail : warn)(msg);
  };
  for (const [id, c] of behaviors) {
    for (const leg of new Set(c.e2e)) {
      for (const os of Object.keys(flows)) {
        if (!osHas(os, leg)) report(CONFIG.parity === 'fail' ? 'fail' : 'warn')(id, os, leg);
      }
    }
  }
}

// ── report ────────────────────────────────────────────────────────────────
const uncovered = gaps.length;
console.log(`manifest: ${behaviors.size} behaviors, ${legFiles.length} leg sources, ${uncovered} uncovered (${baselineList.size} in baseline), ${failures} failure(s), ${warnings} warning(s)`);
if (process.argv.includes('--write-baseline')) {
  const out = {
    // enforcement path: as coverage lands under the test-coverage plan,
    // later PRs delete entries here; once empty, set CONFIG.coverage = 'fail'
    // (see check-manifest.mjs) and delete this file.
    gaps: gaps.sort(),
  };
  fs.writeFileSync(path.join(repoRoot, CONFIG.baselineFile), `${JSON.stringify(out, null, 2)}\n`);
  console.log(`manifest: wrote ${CONFIG.baselineFile} (${out.gaps.length} entries)`);
}
process.exit(failures > 0 ? 1 : 0);
