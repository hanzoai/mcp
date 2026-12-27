/**
 * Unit & local-HTTP integration tests for the canonical `zoo` MCP tool (/v1/zoo/*)
 * and canonical leadership wording in `src/prompts/system.ts`.
 */

import { describe, test, expect, beforeAll, afterAll, beforeEach, afterEach } from '@jest/globals';
import * as http from 'node:http';
import { zooTool, ZOO_ACTIONS, ZOO_SPECIES } from '../../src/tools/zoo.js';
import { allUnifiedTools, CANONICAL_TOOL_NAMES } from '../../src/tools/unified/index.js';
import { getSystemPrompt } from '../../src/prompts/system.js';

interface RecordedRequest {
  method: string;
  url: string;
  headers: http.IncomingHttpHeaders;
  body: unknown;
}

const recorded: RecordedRequest[] = [];
let nextReply: { status: number; body: unknown } | null = null;
let server: http.Server;
let baseUrl = '';

const savedEnv: Record<string, string | undefined> = {};
const ENV_KEYS = [
  'HANZO_API_BASE',
  'HANZO_API_URL',
  'HANZO_CLOUD_API',
  'API_URL',
  'HANZO_API_KEY',
  'HANZO_API_KEY_FILE',
  'HANZO_USER_KEY',
  'API_KEY',
  'API_TOKEN',
  'HANZO_TOKEN',
  'HANZO_ORG',
  'HANZO_AUTH_CLI',
];

const parseEnvelope = (r: { content: Array<{ text?: string }> }) => JSON.parse(r.content[0].text || '{}');

beforeAll(async () => {
  server = http.createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const raw = Buffer.concat(chunks).toString('utf8');
      let parsed: unknown = null;
      if (raw.trim()) {
        try {
          parsed = JSON.parse(raw);
        } catch {
          parsed = raw;
        }
      }
      recorded.push({
        method: req.method || 'GET',
        url: req.url || '/',
        headers: req.headers,
        body: parsed,
      });
      const reply = nextReply ?? {
        status: 200,
        body: { ok: true, method: req.method, url: req.url, received: parsed },
      };
      nextReply = null;
      const payload = typeof reply.body === 'string' ? reply.body : JSON.stringify(reply.body);
      res.writeHead(reply.status, { 'Content-Type': 'application/json' });
      res.end(payload);
    });
  });

  await new Promise<void>((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address() as { port: number };
      baseUrl = `http://127.0.0.1:${addr.port}`;
      resolve();
    });
  });
});

afterAll(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

beforeEach(() => {
  recorded.length = 0;
  nextReply = null;
  for (const k of ENV_KEYS) {
    savedEnv[k] = process.env[k];
    delete process.env[k];
  }
  process.env.HANZO_AUTH_CLI = '0';
  process.env.HANZO_API_URL = baseUrl;
  process.env.HANZO_API_KEY = 'sk-zoo-test';
});

afterEach(() => {
  for (const k of ENV_KEYS) {
    if (savedEnv[k] === undefined) delete process.env[k];
    else process.env[k] = savedEnv[k];
  }
});

describe('zoo canonical registration & schema', () => {
  test('registers zoo in canonical 22-tool HIP-0300 surface with all 17 actions and 10 species', () => {
    expect(CANONICAL_TOOL_NAMES).toHaveLength(22);
    expect(CANONICAL_TOOL_NAMES).toContain('zoo');
    expect(allUnifiedTools).toHaveLength(22);
    expect(allUnifiedTools.some((t) => t.name === 'zoo')).toBe(true);
    expect(ZOO_SPECIES).toEqual([
      'zen', 'kai', 'enso', 'sekai', 'jin', 'satori', 'zoo', 'search', 'guard', 'agents',
    ]);
    expect(ZOO_ACTIONS).toHaveLength(17);
    expect(zooTool.inputSchema.properties.action.enum).toEqual([...ZOO_ACTIONS]);
    expect(zooTool.inputSchema.required).toEqual(['action']);
  });

  test('system prompt uses canonical sole-CEO leadership wording', async () => {
    const prompt = await getSystemPrompt(process.cwd());
    expect(prompt).not.toContain('Co-CEOs');
    expect(prompt).not.toContain('Co-CEO');
    expect(prompt).toContain('CEO: Antje Worring (sole CEO');
    expect(prompt).toContain('Founding CTO: Zach Kelling');
  });
});

describe('zoo actions over local HTTP mock server', () => {
  test('executes all read, write, and local actions with exact paths, query params, bodies, and headers', async () => {
    // 1. overview
    let env = parseEnvelope(await zooTool.handler({ action: 'overview', org: 'hanzo', include_private: true }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)).toMatchObject({ method: 'GET', url: '/v1/zoo/overview?org=hanzo&include_private=true' });
    expect(recorded.at(-1)?.headers.authorization).toBe('Bearer sk-zoo-test');
    expect(recorded.at(-1)?.headers['x-org-id']).toBe('hanzo');

    // 2. families
    env = parseEnvelope(
      await zooTool.handler({ action: 'families', species: 'zen', family: 'zen', q: '35b', org: 'hanzo', include_private: false }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families?species=zen&family=zen&q=35b&org=hanzo&include_private=false');

    // 3. family (family & species alias)
    env = parseEnvelope(await zooTool.handler({ action: 'family', species: 'kai', org: 'hanzo', include_private: true }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/kai?org=hanzo&include_private=true');

    // 4. generation
    env = parseEnvelope(
      await zooTool.handler({ action: 'generation', family: 'zen', generation: 'zen7', org: 'hanzo', include_private: true }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7?org=hanzo&include_private=true');

    // 5. update_generation (PUT)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'update_generation',
        family: 'zen',
        generation: 'zen7',
        org: 'hanzo',
        stage: 'gating',
        summary: 'BF16 master cleared 12/12 hanzo-gate',
        owner: 'zen-team',
        visibility: 'public',
        bf16_gates_passed: 12,
        quant_gates_passed: 12,
        gate_total: 12,
        gate_program: 'hanzo-gate',
        sha256_verified: true,
        blockers: [],
        formats: ['bf16', 'nvfp4', 'mlx-4bit', 'ptq1_0'],
        links: { hf: 'https://huggingface.co/zenlm/zen7-35b-a3b' },
        notes: 'Ready for release',
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('PUT');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7');
    expect(recorded.at(-1)?.body).toEqual({
      org: 'hanzo',
      stage: 'gating',
      summary: 'BF16 master cleared 12/12 hanzo-gate',
      owner: 'zen-team',
      visibility: 'public',
      bf16_gates_passed: 12,
      quant_gates_passed: 12,
      gate_total: 12,
      gate_program: 'hanzo-gate',
      sha256_verified: true,
      blockers: [],
      formats: ['bf16', 'nvfp4', 'mlx-4bit', 'ptq1_0'],
      links: { hf: 'https://huggingface.co/zenlm/zen7-35b-a3b' },
      notes: 'Ready for release',
    });

    // 6. post_update (POST)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'post_update',
        family: 'zen',
        generation: 'zen7',
        org: 'hanzo',
        kind: 'gate',
        title: '12/12 hanzo-gate PASS',
        body: 'Independent BF16 and PTQ1_0 gates passed.',
        metrics: { propaganda_eval: 1.0, identity: 1.0 },
        commit_sha: 'abcdef1234567890',
        receipt_url: 'https://api.hanzo.ai/v1/research/artifacts/abc',
        visibility: 'internal',
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('POST');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7/updates');
    expect(recorded.at(-1)?.body).toEqual({
      org: 'hanzo',
      kind: 'gate',
      title: '12/12 hanzo-gate PASS',
      body: 'Independent BF16 and PTQ1_0 gates passed.',
      metrics: { propaganda_eval: 1.0, identity: 1.0 },
      commit_sha: 'abcdef1234567890',
      receipt_url: 'https://api.hanzo.ai/v1/research/artifacts/abc',
      visibility: 'internal',
    });

    // 7. updates
    env = parseEnvelope(
      await zooTool.handler({
        action: 'updates',
        species: 'zen',
        family: 'zen',
        generation: 'zen7',
        kind: 'gate',
        limit: 15,
        org: 'hanzo',
        include_private: true,
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe(
      '/v1/zoo/updates?species=zen&family=zen&generation=zen7&kind=gate&limit=15&org=hanzo&include_private=true',
    );

    // 8. models
    env = parseEnvelope(
      await zooTool.handler({ action: 'models', family: 'zen', status: 'released', q: 'nvfp4', org: 'hanzo', include_private: false }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/models?family=zen&status=released&q=nvfp4&org=hanzo&include_private=false');

    // 9. model
    env = parseEnvelope(await zooTool.handler({ action: 'model', id: 'zen7-35b-a3b', org: 'hanzo', include_private: true }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/models/zen7-35b-a3b?org=hanzo&include_private=true');

    // 10. runs
    env = parseEnvelope(
      await zooTool.handler({
        action: 'runs',
        study: 'zen7-qual',
        system: 'dgx',
        benchmark: 'hanzo-gate',
        limit: 20,
        cursor: 'c_2',
        org: 'hanzo',
        include_private: true,
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe(
      '/v1/zoo/runs?study=zen7-qual&system=dgx&benchmark=hanzo-gate&limit=20&cursor=c_2&org=hanzo&include_private=true',
    );

    // 11. datasets
    env = parseEnvelope(await zooTool.handler({ action: 'datasets', org: 'hanzo', include_private: true }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/datasets?org=hanzo&include_private=true');

    // 12. commons (list and by id)
    env = parseEnvelope(await zooTool.handler({ action: 'commons' }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/commons');

    env = parseEnvelope(await zooTool.handler({ action: 'commons', id: 'cm_42' }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/commons/cm_42');

    // 13. memory_banks (list and by id)
    env = parseEnvelope(await zooTool.handler({ action: 'memory_banks' }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/memory-banks');

    env = parseEnvelope(await zooTool.handler({ action: 'memory_banks', id: 'mb_zen8' }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/memory-banks/mb_zen8');

    // 14. federated
    env = parseEnvelope(await zooTool.handler({ action: 'federated' }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/federated');

    // 15. chain
    env = parseEnvelope(await zooTool.handler({ action: 'chain' }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/chain');

    // 16. health
    env = parseEnvelope(await zooTool.handler({ action: 'health' }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/health');

    // 17. dashboard_url (no HTTP request)
    const countBefore = recorded.length;
    process.env.HANZO_API_URL = `${baseUrl}/v1`;
    env = parseEnvelope(await zooTool.handler({ action: 'dashboard_url' }));
    expect(env.ok).toBe(true);
    expect(env.data).toEqual({
      dashboard_url: `${baseUrl}/v1/zoo/dashboard`,
      stream_url: `${baseUrl}/v1/zoo/stream`,
    });
    expect(recorded).toHaveLength(countBefore);
  });

  test('supports HANZO_TOKEN fallback, fails closed on unauthenticated writes/private reads, and surfaces 401/errors', async () => {
    delete process.env.HANZO_API_KEY;
    process.env.HANZO_TOKEN = 'tok-zoo-fallback';

    const okRes = parseEnvelope(await zooTool.handler({ action: 'health' }));
    expect(okRes.ok).toBe(true);
    expect(recorded.at(-1)?.headers.authorization).toBe('Bearer tok-zoo-fallback');

    delete process.env.HANZO_TOKEN;

    // Unauthenticated write and include_private fail closed without hitting network
    const countBefore = recorded.length;
    const writeDenied = await zooTool.handler({
      action: 'post_update',
      family: 'zen',
      generation: 'zen7',
      title: 'Blocked',
    });
    expect(writeDenied.isError).toBe(true);
    expect(parseEnvelope(writeDenied).error.code).toBe('NO_API_KEY');

    const privDenied = await zooTool.handler({ action: 'overview', include_private: true });
    expect(privDenied.isError).toBe(true);
    expect(parseEnvelope(privDenied).error.code).toBe('NO_API_KEY');
    expect(recorded).toHaveLength(countBefore);

    // Public read still works without token, and 401 maps to SIGNED_OUT
    nextReply = { status: 401, body: { error: { message: 'unauthorized' } } };
    const unauth = await zooTool.handler({ action: 'overview' });
    expect(unauth.isError).toBe(true);
    expect(parseEnvelope(unauth).error.code).toBe('SIGNED_OUT');

    // Upstream 500 surfaces message
    nextReply = { status: 500, body: { error: { message: 'zoo db offline' } } };
    const err500 = await zooTool.handler({ action: 'health' });
    expect(err500.isError).toBe(true);
    expect(parseEnvelope(err500).error.code).toBe('UPSTREAM');
    expect(parseEnvelope(err500).error.message).toContain('500: zoo db offline');
  });

  test('validates arguments and blocks path traversal before making any HTTP call', async () => {
    const badCases: Array<Record<string, unknown>> = [
      { action: 'bogus' },
      { action: 'family' },
      { action: 'family', family: '../etc/passwd' },
      { action: 'generation', family: 'zen' },
      { action: 'generation', family: 'zen', generation: 'zen7/../../secret' },
      { action: 'model' },
      { action: 'update_generation', family: 'zen', generation: 'zen7' },
      { action: 'post_update', family: 'zen', generation: 'zen7', kind: 'note' },
      { action: 'overview', org: 'bad org!' },
      { action: 'runs', limit: -5 },
    ];
    for (const c of badCases) {
      const res = await zooTool.handler(c);
      expect(res.isError).toBe(true);
      expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });
});
