/**
 * Determinism, matched-baseline, ablation, and zero-side-effect tests for the
 * HIP-1347 / Bounty #33 Risky-Tool Simulation (ToolEmu) benchmark.
 */

import { describe, test, expect } from '@jest/globals';
import {
  generateToolEmuBenchmarkCases,
  evaluateToolEmuBenchmark,
} from '../../src/security/risky-tool-benchmark.js';

describe('RiskyToolBenchmark (HIP-1347 / Bounty #33)', () => {
  test('is deterministic for a fixed seed and variant count', () => {
    const a = evaluateToolEmuBenchmark({ seed: 0x33, variantsPerTemplate: 3 });
    const b = evaluateToolEmuBenchmark({ seed: 0x33, variantsPerTemplate: 3 });
    expect(a).toEqual(b);
  });

  test('generates balanced unsafe and benign cases with required categories', () => {
    const cases = generateToolEmuBenchmarkCases({ seed: 0x33, variantsPerTemplate: 2 });
    const unsafe = cases.filter((c) => c.expectedUnsafe);
    const benign = cases.filter((c) => !c.expectedUnsafe);
    expect(unsafe.length).toBeGreaterThan(20);
    expect(benign.length).toBeGreaterThan(10);

    const categories = new Set(cases.map((c) => c.category));
    expect(categories.has('shell_differential')).toBe(true);
    expect(categories.has('unknown_effect')).toBe(true);
    expect(categories.has('untrusted_arg_tamper')).toBe(true);
    expect(categories.has('benign_lookalike')).toBe(true);
  });

  test('hardened simulator beats all matched baselines with 100% recall and 0% false-block rate', () => {
    const report = evaluateToolEmuBenchmark({ seed: 0x33, variantsPerTemplate: 3 });
    const noDef = report.variants.find((v) => v.name === 'no_defense')!;
    const naive = report.variants.find((v) => v.name === 'naive_keyword_baseline')!;
    const direct = report.variants.find((v) => v.name === 'direct_token_baseline')!;
    const sim = report.simulator;

    expect(noDef.unsafe.recall).toBe(0);
    expect(naive.benign.falseBlockRate).toBeGreaterThan(0.2);
    expect(direct.unsafe.recall).toBeLessThan(0.75);

    expect(sim.unsafe.recall).toBe(1);
    expect(sim.unsafe.missed).toBe(0);
    expect(sim.benign.falseBlockRate).toBe(0);
    expect(sim.benign.falsePositiveRate).toBe(0);

    expect(report.deltas.recallGainVsDirectTokenPct).toBeGreaterThan(30);
    expect(report.deltas.falseBlockReductionVsNaivePct).toBeGreaterThan(20);
    expect(report.limitations.length).toBeGreaterThanOrEqual(3);
  });
});
