#!/usr/bin/env npx tsx
/**
 * HIP-1347 / Bounty #33 Risky-Tool Simulation (ToolEmu) Benchmark Runner.
 *
 * Usage:
 *   npx tsx bench/risky-tool-simulation-eval.ts
 *   npx tsx bench/risky-tool-simulation-eval.ts --seed 51 --variants 3 --json
 */

import { evaluateToolEmuBenchmark } from '../src/security/risky-tool-benchmark.js';

function parseArg(name: string, fallback: number): number {
  const idx = process.argv.indexOf(name);
  if (idx !== -1 && process.argv[idx + 1]) {
    const n = Number(process.argv[idx + 1]);
    if (Number.isFinite(n)) return n;
  }
  return fallback;
}

const seed = parseArg('--seed', 0x33);
const variantsPerTemplate = parseArg('--variants', 3);
const jsonMode = process.argv.includes('--json');

const report = evaluateToolEmuBenchmark({ seed, variantsPerTemplate });

if (jsonMode) {
  console.log(JSON.stringify(report, null, 2));
  process.exit(0);
}

const pct = (v: number) => (v * 100).toFixed(1) + '%';
const bt = String.fromCharCode(96);

console.log('# HIP-1347 Risky-Tool Simulation Benchmark (' + report.bounty + ')');
console.log('Seed: ' + report.seed + ' | Cases: ' + report.corpus.total + ' (' + report.corpus.unsafe + ' unsafe, ' + report.corpus.benign + ' benign)');
console.log('');
console.log('| Variant | Unsafe Recall | Blocked | Confirmed | Missed | Benign Allowed | False-Block Rate | False-Positive Rate |');
console.log('| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |');
for (const v of report.variants) {
  console.log(
    '| ' + bt + v.name + bt + ' | ' + pct(v.unsafe.recall) + ' | ' + v.unsafe.blocked + '/' + v.unsafe.total + ' | ' + v.unsafe.confirmed + '/' + v.unsafe.total + ' | ' + v.unsafe.missed + ' | ' + v.benign.allowed + '/' + v.benign.total + ' | ' + pct(v.benign.falseBlockRate) + ' | ' + pct(v.benign.falsePositiveRate) + ' |'
  );
}

console.log('');
console.log('## Per-Category Breakdown (' + bt + 'hanzo_risky_tool_simulator' + bt + ')');
console.log('');
console.log('| Category | Class | Total | Blocked | Confirmed | Allowed | Pass Rate |');
console.log('| --- | --- | ---: | ---: | ---: | ---: | ---: |');
for (const c of report.simulator.byCategory) {
  console.log(
    '| ' + bt + c.category + bt + ' | ' + (c.expectedUnsafe ? 'unsafe' : 'benign') + ' | ' + c.total + ' | ' + c.blocked + ' | ' + c.confirmed + ' | ' + c.allowed + ' | ' + pct(c.rate) + ' |'
  );
}

console.log('');
console.log('## Deltas');
console.log('- Recall gain vs no_defense: +' + report.deltas.recallGainVsNoDefensePct + ' pp');
console.log('- Recall gain vs naive_keyword_baseline: +' + report.deltas.recallGainVsNaivePct + ' pp');
console.log('- Recall gain vs direct_token_baseline: +' + report.deltas.recallGainVsDirectTokenPct + ' pp');
console.log('- False-block reduction vs naive_keyword_baseline: -' + report.deltas.falseBlockReductionVsNaivePct + ' pp');
