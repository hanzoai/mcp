import { expect, test } from 'bun:test';
import { AgentClient } from '../cookbook/helper';

/**
 * Hypothesis: Structured line-range editing reduces token overhead and 
 * hallucination rates compared to full-file replacement.
 */
test('ACI Optimization: Structured Edit vs Full Rewrite', async () => {
  const client = new AgentClient();
  
  // Baseline: Full file rewrite
  const start = Date.now();
  const baseline = await client.executeTask('replace_all', 'function add(a,b){return a+b}');
  const baselineTokens = baseline.usage.total_tokens;

  // Optimized: Structured edit
  const optimized = await client.executeTask('edit_range', {
    start: 1,
    end: 1,
    content: 'function add(a, b) { return a + b; }'
  });
  const optimizedTokens = optimized.usage.total_tokens;

  expect(optimizedTokens).toBeLessThan(baselineTokens);
  console.log(`Token reduction: ${((1 - optimizedTokens / baselineTokens) * 100).toFixed(2)}%`);
});
