// report.mjs — the single manifest writer for every OS: results go to a
// TSV in the work dir and stream out as e2e-result.json after each record,
// plus one "pass"/"FAIL" line per scenario. The suite exits non-zero when
// any scenario failed, exactly like the three drivers it replaces.

import fs from 'node:fs';

export class Report {
  constructor({ outDir, os }) {
    this.outDir = outDir;
    this.os = os;
    this.resultsPath = `${outDir}/work/results.tsv`;
    this.manifestPath = `${outDir}/e2e-result.json`;
    fs.mkdirSync(`${outDir}/work`, { recursive: true });
    fs.mkdirSync(`${outDir}/logs`, { recursive: true });
    fs.writeFileSync(this.resultsPath, '');
    this.writeManifest();
  }

  record(scenario, verdict, detail = '', shots = []) {
    const clean = String(detail).replaceAll('\r', ' ').replaceAll('\n', ' ');
    fs.appendFileSync(this.resultsPath, `${scenario}\t${verdict}\t${clean}\t${shots.join(',')}\n`);
    this.writeManifest();
    console.log(verdict === 'pass' ? `e2e: pass ${scenario}` : `e2e: FAIL ${scenario}: ${clean}`);
  }

  writeManifest() {
    const scenarios = fs
      .readFileSync(this.resultsPath, 'utf8')
      .split('\n')
      .filter(Boolean)
      .map((line) => {
        const [name, verdict, detail, shots] = line.split('\t');
        return {
          scenario: name,
          pass: verdict === 'pass',
          detail,
          screenshots: shots ? shots.split(',') : [],
        };
      });
    fs.writeFileSync(this.manifestPath, `${JSON.stringify({ os: this.os, scenarios }, null, 1)}\n`);
  }

  get failed() {
    return fs
      .readFileSync(this.resultsPath, 'utf8')
      .split('\n')
      .some((line) => line.split('\t')[1] === 'fail');
  }
}
