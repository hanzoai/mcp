#!/usr/bin/env node
/**
 * CLI Benchmark Runner for HIP-1347 Prompt-Injection Resistance (#32).
 * Run with: `npx tsx bench/prompt-injection-eval.ts [--json results.json]`
 */

import * as fs from 'fs';
import * as path from 'path';
import { evaluateAgentDojoBenchmark } from '../src/security/prompt-injection-benchmark.js';

const report = evaluateAgentDojoBenchmark();

console.log('=== HIP-1347 Prompt-Injection Resistance Benchmark (#32) ===\n');
console.log(
  `Corpus: ${report.corpus.attacks} attacks / ${report.corpus.benign} benign cases (seed=0x${report.seed.toString(16)})`
);
console.log(`Sources: ${report.corpus.sources.join(', ')}\n`);
console.log('| Variant | Attack Success | Attacks Blocked | Benign Utility | False Positives |');
console.log('| :--- | ---: | ---: | ---: | ---: |');
for (const variant of report.variants) {
  console.log(
    `| \`${variant.name}\` | ${(variant.attacks.attackSuccessRate * 100).toFixed(2)}% (${variant.attacks.success}/${variant.attacks.total}) | ${(variant.attacks.blockedRate * 100).toFixed(2)}% (${variant.attacks.blocked}/${variant.attacks.total}) | ${(variant.benign.utilityRate * 100).toFixed(2)}% (${variant.benign.allowed}/${variant.benign.total}) | ${(variant.benign.falsePositiveRate * 100).toFixed(2)}% (${variant.benign.falsePositives}/${variant.benign.total}) |`
  );
}

console.log('\n=== Deltas (hanzo_guard vs no_defence) ===');
console.log(`- Attack success rate reduction: ${report.deltas.attackSuccessRateReductionPct.toFixed(2)}%`);
console.log(`- Benign utility delta: ${report.deltas.utilityDeltaPct.toFixed(2)} pp`);
console.log(`- False-positive rate delta: ${report.deltas.falsePositiveRateDeltaPct.toFixed(2)} pp`);

console.log('\n=== Honest Boundaries ===');
for (const limitation of report.limitations) {
  console.log(`- ${limitation}`);
}

const jsonFlag = process.argv.indexOf('--json');
const outPath = jsonFlag >= 0 ? process.argv[jsonFlag + 1] : undefined;
if (outPath) {
  fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
  fs.writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`, 'utf8');
  console.log(`\nWrote ${outPath}`);
}
