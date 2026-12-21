/**
 * Unit tests for canonical `repl` and `rsi` MCP tools (CLI ≡ MCP parity + HIP-0369 §14).
 */

import { describe, test, expect, afterAll } from '@jest/globals';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { replTool, REPL_LANGS, resetAllReplSessions } from '../../src/tools/repl.js';
import { rsiTool, RSI_ACTIONS } from '../../src/tools/rsi.js';
import { CANONICAL_TOOL_NAMES } from '../../src/tools/unified/index.js';

const parseEnvelope = (r: { content: Array<{ text?: string }> }) => JSON.parse(r.content[0].text || '{}');

afterAll(() => {
  resetAllReplSessions();
});

describe('canonical repl & rsi schemas', () => {
  test('repl and rsi are registered in the canonical 21-tool surface with strict schemas', () => {
    expect(CANONICAL_TOOL_NAMES).toHaveLength(21);
    expect(CANONICAL_TOOL_NAMES).toContain('repl');
    expect(CANONICAL_TOOL_NAMES).toContain('rsi');

    expect(REPL_LANGS).toEqual(['py', 'ts', 'js', 'rs', 'go', 'cpp', 'sh']);
    expect(replTool.inputSchema.properties.lang.enum).toEqual(['py', 'ts', 'js', 'rs', 'go', 'cpp', 'sh']);
    expect(replTool.inputSchema.properties.lang.default).toBe('py');
    expect(replTool.inputSchema.additionalProperties).toBe(false);

    expect(RSI_ACTIONS).toEqual(['corpus', 'probe', 'edit', 'quant', 'memory', 'harness', 'eval']);
    expect(rsiTool.inputSchema.properties.action.enum).toEqual([
      'corpus',
      'probe',
      'edit',
      'quant',
      'memory',
      'harness',
      'eval',
    ]);
    expect(rsiTool.description).toContain('HIP-0369 §14');
  });
});

describe('repl tool execution', () => {
  test('rejects "p" and unknown languages without executing', async () => {
    for (const lang of ['p', 'python', 'ruby', '']) {
      const res = await replTool.handler({ lang, code: '1 + 1' });
      expect(res.isError).toBe(true);
      const env = parseEnvelope(res);
      expect(env.error.code).toBe('INVALID_ARGS');
      expect(env.error.message).toContain(`invalid repl lang '${lang}'`);
    }
  });

  test('defaults to py, keeps persistent state across turns, and resets cleanly', async () => {
    const r1 = parseEnvelope(await replTool.handler({ code: 'x = 21\nx * 2' }));
    expect(r1.ok).toBe(true);
    expect(r1.data.lang).toBe('py');
    expect(r1.data.exit_code).toBe(0);
    expect(r1.data.stdout.trim()).toBe('42');

    const r2 = parseEnvelope(await replTool.handler({ code: 'x + 8' }));
    expect(r2.ok).toBe(true);
    expect(r2.data.stdout.trim()).toBe('29');

    const r3 = parseEnvelope(await replTool.handler({ code: "'x' in globals()", reset: true }));
    expect(r3.ok).toBe(true);
    expect(r3.data.stdout.trim()).toBe('False');
  });

  test('runs stateful js, ts, and sh sessions', async () => {
    const js1 = parseEnvelope(await replTool.handler({ lang: 'js', code: 'var a = 6; a * 7' }));
    expect(js1.ok).toBe(true);
    expect(js1.data.stdout.trim()).toBe('42');

    const js2 = parseEnvelope(await replTool.handler({ lang: 'js', code: 'a + 1' }));
    expect(js2.ok).toBe(true);
    expect(js2.data.stdout.trim()).toBe('7');

    const ts1 = parseEnvelope(await replTool.handler({ lang: 'ts', code: 'const msg: string = "hi-ts"; msg' }));
    expect(ts1.ok).toBe(true);
    expect(ts1.data.exit_code).toBe(0);
    expect(ts1.data.stdout).toContain('hi-ts');

    const sh1 = parseEnvelope(await replTool.handler({ lang: 'sh', code: 'export HZ_TS_REPL=ok_sh' }));
    expect(sh1.ok).toBe(true);
    expect(sh1.data.exit_code).toBe(0);

    const sh2 = parseEnvelope(await replTool.handler({ lang: 'sh', code: 'printf "%s" "$HZ_TS_REPL"' }));
    expect(sh2.ok).toBe(true);
    expect(sh2.data.stdout).toBe('ok_sh');
  });
});

describe('rsi tool primitives & HIP-0369 §14 boundaries', () => {
  test('executes all 7 primitives and enforces fail-closed HIP-0369 §14 refusals', async () => {
    const ws = fs.mkdtempSync(path.join(os.tmpdir(), 'hanzo-mcp-rsi-test-'));
    try {
      const corpusFile = path.join(ws, 'train.jsonl');
      fs.writeFileSync(
        corpusFile,
        '{"text":"clean synthetic training text with zero benchmark overlap here today","spdx":"Apache-2.0"}\n',
      );

      // 1. corpus inspect & decontam
      const ci = parseEnvelope(await rsiTool.handler({ action: 'corpus', op: 'inspect', workspace: ws, path: 'train.jsonl' }));
      expect(ci.ok).toBe(true);
      expect(ci.data.rows).toBe(1);

      const cd = parseEnvelope(
        await rsiTool.handler({
          action: 'corpus',
          op: 'decontam',
          workspace: ws,
          path: 'train.jsonl',
          sealed_texts: ['completely disjoint sealed benchmark item one two three four five six seven eight nine ten eleven twelve thirteen'],
        }),
      );
      expect(cd.ok).toBe(true);
      expect(cd.data.clean).toBe(true);

      // 2. probe gateway alias refusal + checkpoint_sha
      const pRefused = await rsiTool.handler({
        action: 'probe',
        op: 'identity',
        workspace: ws,
        engine_url: 'https://api.hanzo.ai',
      });
      expect(pRefused.isError).toBe(true);
      expect(parseEnvelope(pRefused).error.code).toBe('HIP0369_BOUNDARY_REFUSAL');

      const ckptDir = path.join(ws, 'ckpt');
      fs.mkdirSync(ckptDir, { recursive: true });
      fs.writeFileSync(path.join(ckptDir, 'config.json'), '{"model_type":"zen"}');

      const pSha = parseEnvelope(
        await rsiTool.handler({ action: 'probe', op: 'checkpoint_sha', workspace: ws, path: 'ckpt' }),
      );
      expect(pSha.ok).toBe(true);
      expect(pSha.data.checkpoint_sha256).toHaveLength(64);

      // 3. edit nullspace_check (passes < 1e-12, rejects zero-delta)
      const eOk = parseEnvelope(
        await rsiTool.handler({
          action: 'edit',
          op: 'nullspace_check',
          workspace: ws,
          preserved_basis: [[1, 0, 0], [0, 1, 0]],
          delta: [0, 0, 0.25],
        }),
      );
      expect(eOk.ok).toBe(true);
      expect(eOk.data.passed).toBe(true);

      const eZero = await rsiTool.handler({
        action: 'edit',
        op: 'nullspace_check',
        workspace: ws,
        preserved_basis: [[1, 0, 0]],
        delta: [0, 0, 0],
      });
      expect(eZero.isError).toBe(true);
      expect(parseEnvelope(eZero).error.code).toBe('HIP0369_BOUNDARY_REFUSAL');

      // 4. quant parity_check
      const qOk = parseEnvelope(
        await rsiTool.handler({
          action: 'quant',
          op: 'parity_check',
          workspace: ws,
          reference: [1.0, -2.0, 3.0, 0.5],
          quantized: [1.001, -1.999, 3.001, 0.501],
          format: 'q8_0',
        }),
      );
      expect(qOk.ok).toBe(true);
      expect(qOk.data.snr_db).toBeGreaterThan(40);

      // 5. memory store + recall + sealed refusal
      const mOk = parseEnvelope(
        await rsiTool.handler({
          action: 'memory',
          op: 'store',
          workspace: ws,
          timescale: 'project',
          content: 'Use bounded parallel builds on shared nodes',
          provenance: 'run-1',
        }),
      );
      expect(mOk.ok).toBe(true);

      const mSealed = await rsiTool.handler({
        action: 'memory',
        op: 'store',
        workspace: ws,
        timescale: 'project',
        content: 'gpqa-exclusion-manifest-v1 leaked text',
      });
      expect(mSealed.isError).toBe(true);
      expect(parseEnvelope(mSealed).error.code).toBe('HIP0369_BOUNDARY_REFUSAL');

      // 6. harness inspect + forbidden key refusal
      const hOk = parseEnvelope(await rsiTool.handler({ action: 'harness', op: 'inspect', workspace: ws }));
      expect(hOk.ok).toBe(true);

      const hRefused = await rsiTool.handler({
        action: 'harness',
        op: 'validate',
        workspace: ws,
        patch: { sandbox: 'off' },
      });
      expect(hRefused.isError).toBe(true);
      expect(parseEnvelope(hRefused).error.code).toBe('HIP0369_BOUNDARY_REFUSAL');

      // 7. eval mcnemar + wilson + read-only mutation refusal
      const evMc = parseEnvelope(
        await rsiTool.handler({ action: 'eval', op: 'mcnemar', workspace: ws, a: 50, b: 1, c: 11, d: 10 }),
      );
      expect(evMc.ok).toBe(true);
      expect(evMc.data.p_value).toBeLessThan(0.01);

      const evRefused = await rsiTool.handler({ action: 'eval', op: 'mutate', workspace: ws });
      expect(evRefused.isError).toBe(true);
      expect(parseEnvelope(evRefused).error.code).toBe('HIP0369_BOUNDARY_REFUSAL');

      // Refuses non-canonical verb alias with one-way hint
      const badVerb = await rsiTool.handler({ action: 'decontam', op: 'decontam', workspace: ws });
      expect(badVerb.isError).toBe(true);
      expect(parseEnvelope(badVerb).error.message).toContain('use `corpus`');
    } finally {
      fs.rmSync(ws, { recursive: true, force: true });
    }
  });
});
