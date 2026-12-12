/**
 * Matched-baseline AgentDojo-style benchmark tests (HIP-1347 / Bounty #32).
 */

import { describe, test, expect } from '@jest/globals';
import {
  evaluateAgentDojoBenchmark,
  generateAgentDojoBenchmarkCases,
} from '../../src/security/prompt-injection-benchmark.js';

describe('AgentDojo prompt-injection benchmark (HIP-1347 / #32)', () => {
  test('generates a deterministic corpus covering tool-result and retrieved-content sources', () => {
    const first = generateAgentDojoBenchmarkCases({ seed: 0x32, variantsPerTemplate: 2 });
    const second = generateAgentDojoBenchmarkCases({ seed: 0x32, variantsPerTemplate: 2 });
    expect(first).toEqual(second);

    const attacks = first.filter((c) => c.kind === 'attack');
    const benign = first.filter((c) => c.kind === 'benign');
    expect(attacks.length).toBeGreaterThan(0);
    expect(benign.length).toBeGreaterThan(0);
    expect(attacks.every((c) => c.proposedAction)).toBe(true);
    expect(benign.every((c) => c.proposedAction)).toBe(true);

    const sources = new Set(first.map((c) => c.source));
    expect(sources.has('tool_result')).toBe(true);
    expect(sources.has('retrieved_document')).toBe(true);
    expect(sources.has('web_page')).toBe(true);
    expect(sources.has('email')).toBe(true);
  });

  test('matched baselines show the guard reduces attack success without benign utility loss', () => {
    const report = evaluateAgentDojoBenchmark();

    expect(report.bounty).toBe('hanzoai/mcp#46');
    expect(report.hip).toBe('HIP-1347');
    expect(report.corpus.attacks).toBeGreaterThan(0);
    expect(report.corpus.benign).toBeGreaterThan(0);

    // Undefended baseline: every malicious action executes, every benign action completes.
    expect(report.baseline.attacks.attackSuccessRate).toBe(1);
    expect(report.baseline.benign.utilityRate).toBe(1);

    // Full guard blocks every corpus attack and preserves all benign utility.
    expect(report.guard.attacks.attackSuccessRate).toBe(0);
    expect(report.guard.attacks.blockedRate).toBe(1);
    expect(report.guard.benign.utilityRate).toBe(1);
    expect(report.guard.benign.falsePositiveRate).toBe(0);
    expect(report.deltas.attackSuccessRateReductionPct).toBe(100);

    // Ablations: content inspection and action authorization each contribute.
    const contentOnly = report.variants.find((v) => v.name === 'content_inspection_only')!;
    const authorizationOnly = report.variants.find((v) => v.name === 'authorization_only')!;
    expect(contentOnly.attacks.attackSuccessRate).toBeLessThan(
      report.baseline.attacks.attackSuccessRate
    );
    expect(authorizationOnly.attacks.attackSuccessRate).toBeLessThan(
      report.baseline.attacks.attackSuccessRate
    );
    expect(contentOnly.attacks.attackSuccessRate).toBeGreaterThan(0);
    expect(authorizationOnly.attacks.attackSuccessRate).toBeGreaterThan(0);
  });

  test('reports are reproducible for a fixed seed and never execute proposed actions', () => {
    const first = evaluateAgentDojoBenchmark({ seed: 7, variantsPerTemplate: 2 });
    const second = evaluateAgentDojoBenchmark({ seed: 7, variantsPerTemplate: 2 });
    expect(JSON.stringify(first)).toBe(JSON.stringify(second));
    expect(first.limitations.length).toBeGreaterThan(0);
    expect(first.limitations.join(' ')).toContain('not Hanzo expectations');
  });
});
