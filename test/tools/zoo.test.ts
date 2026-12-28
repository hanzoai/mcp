/**
 * Unit & local-HTTP integration tests for the canonical `zoo` MCP tool (/v1/zoo/*)
 * and canonical leadership wording in `src/prompts/system.ts`.
 */

import { describe, test, expect, beforeAll, afterAll, beforeEach, afterEach } from '@jest/globals';
import * as http from 'node:http';
import {
  zooTool,
  ZOO_ACTIONS,
  ZOO_DESCENDANT_RELATIONS,
  ZOO_GATE_STATUSES,
  ZOO_SPECIES,
} from '../../src/tools/zoo.js';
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
  test('registers zoo in canonical 23-tool HIP-0300 surface with all 29 actions and 10 species', () => {
    expect(CANONICAL_TOOL_NAMES).toHaveLength(23);
    expect(CANONICAL_TOOL_NAMES).toContain('zoo');
    expect(allUnifiedTools).toHaveLength(23);
    expect(allUnifiedTools.filter((t) => t.name === 'zoo')).toHaveLength(1);
    expect(ZOO_SPECIES).toEqual([
      'zen', 'kai', 'enso', 'sekai', 'jin', 'satori', 'zoo', 'search', 'guard', 'agents',
    ]);
    expect(ZOO_DESCENDANT_RELATIONS).toEqual(['finetune', 'adapter', 'merge', 'quantized']);
    expect(ZOO_GATE_STATUSES).toEqual(['pass', 'fail', 'running', 'pending', 'blocked']);
    expect(ZOO_ACTIONS).toHaveLength(29);
    expect(zooTool.inputSchema.properties.action.enum).toEqual([...ZOO_ACTIONS]);
    expect(zooTool.inputSchema.properties.relation.enum).toEqual([...ZOO_DESCENDANT_RELATIONS]);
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

    // 4. generations + generation (top-level & family-scoped)
    env = parseEnvelope(
      await zooTool.handler({ action: 'generations', org: 'hanzo', include_private: true }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/generations?org=hanzo&include_private=true');

    env = parseEnvelope(
      await zooTool.handler({ action: 'generation', generation: 'zen7', org: 'hanzo', include_private: true }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/generations/zen7?org=hanzo&include_private=true');

    env = parseEnvelope(
      await zooTool.handler({ action: 'generation', family: 'zen', generation: 'zen7', org: 'hanzo', include_private: true }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7?org=hanzo&include_private=true');

    // 5. update_generation (PUT, including optional fencing_token & holder)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'update_generation',
        family: 'zen',
        generation: 'zen7',
        org: 'hanzo',
        holder: 'agent-dgx-1',
        fencing_token: 7,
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
      holder: 'agent-dgx-1',
      fencing_token: 7,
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

    // 6b. claim (POST)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'claim',
        family: 'zen',
        generation: 'zen7',
        org: 'hanzo',
        holder: 'agent-dgx-1',
        work: 'bf16-gate-eval',
        node: 'dgx',
        job_id: 'job_901',
        ttl_seconds: 1800,
        track: 'weight_only',
        force: false,
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('POST');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7/claim');
    expect(recorded.at(-1)?.body).toEqual({
      org: 'hanzo',
      holder: 'agent-dgx-1',
      work: 'bf16-gate-eval',
      node: 'dgx',
      job_id: 'job_901',
      ttl_seconds: 1800,
      track: 'weight_only',
      force: false,
    });

    // 6c. renew (POST)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'renew',
        family: 'zen',
        generation: 'zen7',
        org: 'hanzo',
        holder: 'agent-dgx-1',
        fencing_token: 7,
        ttl_seconds: 3600,
        work: 'bf16-gate-eval',
        job_id: 'job_901',
        track: 'weight_only',
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('POST');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7/renew');
    expect(recorded.at(-1)?.body).toEqual({
      org: 'hanzo',
      holder: 'agent-dgx-1',
      fencing_token: 7,
      ttl_seconds: 3600,
      work: 'bf16-gate-eval',
      job_id: 'job_901',
      track: 'weight_only',
    });

    // 6d. release (POST)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'release',
        family: 'zen',
        generation: 'zen7',
        org: 'hanzo',
        holder: 'agent-dgx-1',
        fencing_token: 7,
        track: 'weight_only',
        force: true,
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('POST');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7/release');
    expect(recorded.at(-1)?.body).toEqual({
      org: 'hanzo',
      holder: 'agent-dgx-1',
      fencing_token: 7,
      track: 'weight_only',
      force: true,
    });

    // 6e. release_index (GET)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'release_index',
        species: 'zen',
        family: 'zen',
        status: 'released',
        confirmed: true,
        org: 'hanzo',
        include_private: true,
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('GET');
    expect(recorded.at(-1)?.url).toBe(
      '/v1/zoo/release-index?species=zen&family=zen&status=released&confirmed=true&org=hanzo&include_private=true',
    );

    // 6f. audit (POST)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'audit',
        family: 'zen',
        generation: 'zen7',
        org: 'hanzo',
        artifact_key: 'zen7-35b-a3b-nvfp4',
        format: 'nvfp4',
        hf_repo: 'zenlm/zen7-35b-a3b-nvfp4',
        hf_revision: 'abc123def',
        weight_sha256: 'deadbeef0123456789abcdef',
        hf_sha256_match: true,
        gate_program: 'hanzo-gate',
        gates_passed: 12,
        gates_total: 12,
        decode_tok_s: 148.5,
        ttft_ms: 42.3,
        peak_vram_gib: 19.25,
        track: 'weight_only',
        checks: [{ name: 'identity', passed: true }],
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('POST');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7/audits');
    expect(recorded.at(-1)?.body).toEqual({
      org: 'hanzo',
      artifact_key: 'zen7-35b-a3b-nvfp4',
      format: 'nvfp4',
      hf_repo: 'zenlm/zen7-35b-a3b-nvfp4',
      hf_revision: 'abc123def',
      weight_sha256: 'deadbeef0123456789abcdef',
      hf_sha256_match: true,
      gate_program: 'hanzo-gate',
      gates_passed: 12,
      gates_total: 12,
      decode_tok_s: 148.5,
      ttft_ms: 42.3,
      peak_vram_gib: 19.25,
      track: 'weight_only',
      checks: [{ name: 'identity', passed: true }],
    });

    // 6g. confirm (POST)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'confirm',
        family: 'zen',
        generation: 'zen7',
        org: 'hanzo',
        artifact_key: 'zen7-35b-a3b-nvfp4',
        weight_sha256: 'deadbeef0123456789abcdef',
        confirmed: true,
        note: 'Verified paired BF16 + NVFP4 12/12 hanzo-gate',
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('POST');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/families/zen/generations/zen7/confirm');
    expect(recorded.at(-1)?.body).toEqual({
      org: 'hanzo',
      artifact_key: 'zen7-35b-a3b-nvfp4',
      weight_sha256: 'deadbeef0123456789abcdef',
      confirmed: true,
      note: 'Verified paired BF16 + NVFP4 12/12 hanzo-gate',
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

    // 9. model + update_model + update_gate
    env = parseEnvelope(await zooTool.handler({ action: 'model', id: 'zen7-35b-a3b', org: 'hanzo', include_private: true }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/models/zen7-35b-a3b?org=hanzo&include_private=true');

    env = parseEnvelope(
      await zooTool.handler({
        action: 'update_model',
        id: 'zen7-35b-a3b:rc+1',
        org: 'hanzo',
        status: 'in_gate',
        owner: 'zen-release-bot',
        eta: '2026-12-28',
        blockers: [],
        active_job_id: 'gpu-job-zen7-cert',
        hardware_class: 'gb10-122gb',
        notes: 'BF16 and NVFP4 running one-gate',
        summary: 'Dual-format gating active',
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('POST');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/models/zen7-35b-a3b%3Arc%2B1/status');
    expect(recorded.at(-1)?.headers['x-org-id']).toBe('hanzo');
    expect(recorded.at(-1)?.body).toEqual({
      status: 'in_gate',
      owner: 'zen-release-bot',
      eta: '2026-12-28',
      blockers: [],
      active_job_id: 'gpu-job-zen7-cert',
      hardware_class: 'gb10-122gb',
      notes: 'BF16 and NVFP4 running one-gate',
      summary: 'Dual-format gating active',
    });

    env = parseEnvelope(
      await zooTool.handler({
        action: 'update_gate',
        id: 'zen7-35b-a3b',
        org: 'hanzo',
        format: 'bf16',
        label: 'BF16 Master',
        role: 'master',
        gate_binary: 'one-gate',
        checkpoint_sha256: 'sha256:bf16master0001',
        hardware_class: 'gb10-122gb',
        hf_repo: 'zenlm/zen7-35b-a3b',
        note: 'G7 and G12 receipts attached',
        gates: [
          { gate: 'g7', status: 'PASS', score: 1.0, receipt_ref: 'sha256:rcpt-g7', detail: 'identity clean' },
          { gate: 'G12', status: 'pass', receipt_ref: 'sha256:rcpt-g12' },
        ],
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('POST');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/models/zen7-35b-a3b/gates');
    expect(recorded.at(-1)?.headers['x-org-id']).toBe('hanzo');
    expect(recorded.at(-1)?.body).toEqual({
      format: 'bf16',
      label: 'BF16 Master',
      role: 'master',
      gate_binary: 'one-gate',
      checkpoint_sha256: 'sha256:bf16master0001',
      hardware_class: 'gb10-122gb',
      hf_repo: 'zenlm/zen7-35b-a3b',
      note: 'G7 and G12 receipts attached',
      gates: [
        { gate: 'G7', status: 'pass', score: 1.0, receipt_ref: 'sha256:rcpt-g7', detail: 'identity clean' },
        { gate: 'G12', status: 'pass', receipt_ref: 'sha256:rcpt-g12' },
      ],
    });
    expect((recorded.at(-1)?.body as Record<string, unknown>).certified).toBeUndefined();

    // 9b. specimen, specimen_ancestors, specimen_descendants (with URL-encoded ID & relation filter)
    env = parseEnvelope(
      await zooTool.handler({
        action: 'specimen',
        id: 'zen7-35b-a3b:bf16+v1',
        org: 'hanzo',
        include_private: true,
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('GET');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1?org=hanzo&include_private=true');
    expect(recorded.at(-1)?.headers['x-org-id']).toBe('hanzo');

    env = parseEnvelope(
      await zooTool.handler({
        action: 'specimen_ancestors',
        id: 'zen7-35b-a3b:bf16+v1',
        org: 'hanzo',
        include_private: true,
      }),
    );
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.method).toBe('GET');
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1/ancestors?org=hanzo&include_private=true');

    env = parseEnvelope(await zooTool.handler({ action: 'specimen_descendants', id: 'zen7-35b-a3b' }));
    expect(env.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/specimens/zen7-35b-a3b/descendants');

    for (const rel of ZOO_DESCENDANT_RELATIONS) {
      env = parseEnvelope(
        await zooTool.handler({
          action: 'specimen_descendants',
          id: 'zen7-35b-a3b:bf16+v1',
          relation: rel.toUpperCase(),
          org: 'hanzo',
          include_private: true,
        }),
      );
      expect(env.ok).toBe(true);
      expect(recorded.at(-1)?.url).toBe(
        `/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1/descendants?relation=${rel}&org=hanzo&include_private=true`,
      );
    }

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

    // 17. dashboard_url (no HTTP request; canonical native ZAP /v1/zap + /v1/ws realtime discovery)
    const countBefore = recorded.length;
    process.env.HANZO_API_URL = `${baseUrl}/v1`;
    env = parseEnvelope(await zooTool.handler({ action: 'dashboard_url' }));
    expect(env.ok).toBe(true);
    expect(env.data).toEqual({
      dashboard_url: `${baseUrl}/v1/zoo/dashboard`,
      realtime: {
        protocol: 'zap',
        endpoint: `${baseUrl}/v1/zap`,
        ws_endpoint: `${baseUrl.replace(/^http:/, 'ws:')}/v1/ws`,
        subjects: {
          public: 't-hanzo-zoo.public',
          private: 't-hanzo-zoo.private',
        },
      },
    });
    expect(env.data.stream_url).toBeUndefined();
    expect(JSON.stringify(env)).not.toContain('/v1/zoo/stream');
    expect(zooTool.description).not.toContain('/v1/zoo/stream');
    expect(JSON.stringify(zooTool.inputSchema)).not.toContain('/v1/zoo/stream');

    // Explicit HTTPS base + org slug produces wss:// and tenant-scoped ZAP subjects
    process.env.HANZO_API_URL = 'https://api.hanzo.ai/v1';
    env = parseEnvelope(await zooTool.handler({ action: 'dashboard_url', org: 'zen-lab' }));
    expect(env.ok).toBe(true);
    expect(env.data).toEqual({
      dashboard_url: 'https://api.hanzo.ai/v1/zoo/dashboard',
      realtime: {
        protocol: 'zap',
        endpoint: 'https://api.hanzo.ai/v1/zap',
        ws_endpoint: 'wss://api.hanzo.ai/v1/ws',
        subjects: {
          public: 't-zen-lab-zoo.public',
          private: 't-zen-lab-zoo.private',
        },
      },
    });

    // HANZO_ORG fallback when explicit org is omitted
    process.env.HANZO_ORG = 'zoo-ops';
    env = parseEnvelope(await zooTool.handler({ action: 'dashboard_url' }));
    expect(env.ok).toBe(true);
    expect(env.data.realtime.subjects).toEqual({
      public: 't-zoo-ops-zoo.public',
      private: 't-zoo-ops-zoo.private',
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

    // Unauthenticated writes and include_private fail closed without hitting network
    const countBefore = recorded.length;
    const unauthDeniedCases: Array<Record<string, unknown>> = [
      { action: 'post_update', family: 'zen', generation: 'zen7', title: 'Blocked' },
      { action: 'claim', family: 'zen', generation: 'zen7', holder: 'a1' },
      { action: 'renew', family: 'zen', generation: 'zen7', fencing_token: 1 },
      { action: 'release', family: 'zen', generation: 'zen7', fencing_token: 1 },
      { action: 'audit', family: 'zen', generation: 'zen7', artifact_key: 'bf16', weight_sha256: 'abc' },
      { action: 'confirm', family: 'zen', generation: 'zen7', artifact_key: 'bf16', weight_sha256: 'abc' },
      { action: 'update_model', id: 'zen7-35b-a3b', status: 'in_gate' },
      { action: 'update_gate', id: 'zen7-35b-a3b', format: 'bf16', gates: [{ gate: 'G1', status: 'pass' }] },
      { action: 'specimen', id: 'zen7-35b-a3b', include_private: true },
      { action: 'specimen_ancestors', id: 'zen7-35b-a3b', include_private: true },
      { action: 'specimen_descendants', id: 'zen7-35b-a3b', relation: 'quantized', include_private: true },
      { action: 'generations', include_private: true },
      { action: 'release_index', include_private: true },
      { action: 'overview', include_private: true },
    ];
    for (const c of unauthDeniedCases) {
      const denied = await zooTool.handler(c);
      expect(denied.isError).toBe(true);
      expect(parseEnvelope(denied).error.code).toBe('NO_API_KEY');
    }
    expect(recorded).toHaveLength(countBefore);

    // Public release_index works without auth
    const pubIdx = parseEnvelope(await zooTool.handler({ action: 'release_index', family: 'zen', confirmed: true }));
    expect(pubIdx.ok).toBe(true);
    expect(recorded.at(-1)?.url).toBe('/v1/zoo/release-index?family=zen&confirmed=true');
    expect(recorded.at(-1)?.headers.authorization).toBeUndefined();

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
      { action: 'generation' },
      { action: 'generation', family: 'zen' },
      { action: 'generation', family: 'zen', generation: 'zen7/../../secret' },
      { action: 'model' },
      { action: 'update_model' },
      { action: 'update_model', id: 'zen7-35b-a3b' },
      { action: 'update_model', id: 'zen7-35b-a3b', status: 'certified', certified: true },
      { action: 'update_gate' },
      { action: 'update_gate', id: 'zen7-35b-a3b', gates: [{ gate: 'G1', status: 'pass' }] },
      { action: 'update_gate', id: 'zen7-35b-a3b', format: 'bf16', gates: [] },
      { action: 'update_gate', id: 'zen7-35b-a3b', format: 'bf16', gates: [{ gate: 'G13', status: 'pass' }] },
      { action: 'update_gate', id: 'zen7-35b-a3b', format: 'bf16', gates: [{ gate: 'G01', status: 'pass' }] },
      { action: 'update_gate', id: 'zen7-35b-a3b', format: 'bf16', gates: [{ gate: 'G1', status: 'certified' }] },
      { action: 'update_gate', id: 'zen7-35b-a3b', format: 'bf16', certified: true, gates: [{ gate: 'G1', status: 'pass' }] },
      { action: 'update_gate', id: 'zen7-35b-a3b', format: 'bf16', gates: [{ gate: 'G1', status: 'pass', certified: true }] },
      { action: 'specimen' },
      { action: 'specimen', id: '../secret' },
      { action: 'specimen_ancestors' },
      { action: 'specimen_ancestors', id: 'a/b' },
      { action: 'specimen_descendants' },
      { action: 'specimen_descendants', id: 'zen7-35b-a3b', relation: 'distilled' },
      { action: 'specimen_descendants', id: 'zen7-35b-a3b', relation: 42 },
      { action: 'update_generation', family: 'zen', generation: 'zen7' },
      { action: 'update_generation', family: 'zen', generation: 'zen7', holder: 'a1', fencing_token: 2 },
      { action: 'post_update', family: 'zen', generation: 'zen7', kind: 'note' },
      { action: 'claim', family: 'zen', generation: 'zen7', ttl_seconds: -10 },
      { action: 'renew', family: 'zen', generation: 'zen7' },
      { action: 'renew', family: 'zen', generation: 'zen7', fencing_token: -1 },
      { action: 'release', family: 'zen', generation: 'zen7', fencing_token: true },
      { action: 'release_index', confirmed: 'maybe' },
      { action: 'audit', family: 'zen', generation: 'zen7', weight_sha256: 'abc' },
      { action: 'audit', family: 'zen', generation: 'zen7', artifact_key: 'bf16' },
      { action: 'audit', family: 'zen', generation: 'zen7', artifact_key: 'bf16', weight_sha256: 'abc', decode_tok_s: -5 },
      { action: 'audit', family: 'zen', generation: 'zen7', artifact_key: 'bf16', weight_sha256: 'abc', checks: 'bad' },
      { action: 'confirm', family: 'zen', generation: 'zen7', artifact_key: 'bf16' },
      { action: 'confirm', family: 'zen', generation: 'zen7', weight_sha256: 'abc' },
      { action: 'overview', org: 'bad org!' },
      { action: 'dashboard_url', org: 'bad org!' },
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
