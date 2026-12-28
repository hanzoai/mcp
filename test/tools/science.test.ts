/**
 * `science` and `research` against a loopback stand-in; mirrors rust/tests/test_science_tool.rs.
 */

import { describe, test, expect, beforeAll, afterAll, beforeEach } from '@jest/globals';
import * as fs from 'node:fs';
import * as http from 'http';
import * as os from 'node:os';
import * as path from 'node:path';
import { AddressInfo } from 'net';
import { researchTool } from '../../src/tools/research.js';
import { scienceTool, SCIENCE_ACTIONS } from '../../src/tools/science.js';
import { CANONICAL_TOOL_NAMES } from '../../src/tools/unified/index.js';

interface RecordedRequest {
  method: string;
  pathname: string;
  query: URLSearchParams;
  headers: http.IncomingHttpHeaders;
  body: string;
}

let server: http.Server;
const recorded: RecordedRequest[] = [];
let nextResponses: Array<{ status?: number; body: unknown }> = [];

let prevApiBase: string | undefined;
let prevResearchBase: string | undefined;
let prevKey: string | undefined;
let prevKeyFile: string | undefined;
let prevOrg: string | undefined;

const parseEnvelope = (r: { content: Array<{ text?: string }> }) => JSON.parse(r.content[0].text || '{}');

beforeAll(async () => {
  server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => { body += chunk; });
    req.on('end', () => {
      const parsed = new URL(req.url || '/', 'http://127.0.0.1');
      recorded.push({
        method: req.method || '',
        pathname: parsed.pathname,
        query: parsed.searchParams,
        headers: req.headers,
        body,
      });

      const next = nextResponses.shift() ?? { status: 200, body: { ok: true, pathname: parsed.pathname } };
      res.writeHead(next.status ?? 200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(next.body));
    });
  });

  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address() as AddressInfo;

  prevApiBase = process.env.HANZO_API_BASE;
  prevResearchBase = process.env.RESEARCH_BASE;
  prevKey = process.env.HANZO_API_KEY;
  prevKeyFile = process.env.HANZO_API_KEY_FILE;
  prevOrg = process.env.HANZO_ORG;

  delete process.env.RESEARCH_BASE;
  delete process.env.HANZO_API_KEY_FILE;
  process.env.HANZO_API_BASE = `http://127.0.0.1:${addr.port}`;
  process.env.HANZO_API_KEY = 'sk-ts-science';
  delete process.env.HANZO_ORG;
});

afterAll(async () => {
  if (prevApiBase === undefined) delete process.env.HANZO_API_BASE; else process.env.HANZO_API_BASE = prevApiBase;
  if (prevResearchBase === undefined) delete process.env.RESEARCH_BASE; else process.env.RESEARCH_BASE = prevResearchBase;
  if (prevKey === undefined) delete process.env.HANZO_API_KEY; else process.env.HANZO_API_KEY = prevKey;
  if (prevKeyFile === undefined) delete process.env.HANZO_API_KEY_FILE; else process.env.HANZO_API_KEY_FILE = prevKeyFile;
  if (prevOrg === undefined) delete process.env.HANZO_ORG; else process.env.HANZO_ORG = prevOrg;
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

beforeEach(() => {
  recorded.length = 0;
  nextResponses = [];
  delete process.env.HANZO_API_KEY_FILE;
  process.env.HANZO_API_KEY = 'sk-ts-science';
  delete process.env.HANZO_ORG;
});


const call = async (args: Record<string, unknown>) => parseEnvelope(await scienceTool.handler(args));
const seen = () => recorded.map((r) => `${r.method} ${r.pathname}${r.query.size ? `?${r.query}` : ''}`);
const sent = (i: number) => JSON.parse(recorded[i].body);

describe('the tool surface', () => {
  test('science has one set of actions and research takes a question only', () => {
    expect(CANONICAL_TOOL_NAMES).toHaveLength(23);
    expect(CANONICAL_TOOL_NAMES).toContain('science');
    expect(CANONICAL_TOOL_NAMES).toContain('research');
    expect(scienceTool.inputSchema.properties.action.enum).toEqual([...SCIENCE_ACTIONS]);
    expect(SCIENCE_ACTIONS).toEqual([
      'run', 'record', 'start', 'runs', 'status', 'cancel', 'machines', 'live', 'scientists', 'studies',
      'hypotheses', 'ledger', 'evidence', 'artifacts', 'candidates', 'compare', 'correlate', 'evaluations',
      'lineage', 'replicate', 'release_status',
    ]);
    const said = JSON.stringify([scienceTool.description, scienceTool.inputSchema]);
    for (const gone of ['/v1/flow', '/v1/workflow', 'gpu-jobs', 'namespace', 'queue', 'dispatch']) {
      expect(said).not.toContain(gone);
    }
    expect(Object.keys(researchTool.inputSchema.properties)).toEqual(['query']);
  });

  test('research asks /v1/ask and says where an action went', async () => {
    for (const [action, hint] of [['jobs', 'use `runs`'], ['dispatch', 'use `run`'], ['runs', '`science` tool'], ['search', 'drop `action`']]) {
      const out = parseEnvelope(await researchTool.handler({ action }));
      expect(out.error.message).toContain(hint);
      expect(out.error.message).not.toContain('\n');
    }
    expect(recorded).toHaveLength(0);
  });
});

describe('science runs', () => {
  test('run posts one dispatched run', async () => {
    nextResponses = [{ status: 201, body: { run_id: 'r-1' } }, { status: 201, body: { run_id: 'r-2' } }];
    const build = await call({
      action: 'run', kind: 'build', command: 'make build', target: 'dgx',
      repo: 'hanzoai/mcp', ref: 'feat/science', idempotency_key: 'idem-1',
    });
    expect(build.data.run_id).toBe('r-1');
    await call({
      action: 'run', kind: 'bench', command: 'gen bench', required_backend: 'CUDA',
      memory_gb: 96, timeout_seconds: 3600, artifact_paths: ['out/result.json'],
      study_id: 'st-1', benchmark: 'gpqa', candidate_id: 'cand-1',
      body: { expected_questions: 198, dispatch: false },
    });

    expect(seen()).toEqual(['POST /v1/science/runs', 'POST /v1/science/runs']);
    expect(recorded[0].headers['idempotency-key']).toBe('idem-1');
    expect(sent(0)).toMatchObject({ dispatch: true, kind: 'build', command: 'make build', target: 'dgx', ref: 'feat/science' });
    expect(sent(1)).toMatchObject({
      dispatch: true, benchmark_id: 'gpqa', study_id: 'st-1', memory_gb: 96,
      timeout_seconds: 3600, artifact_paths: ['out/result.json'], expected_questions: 198,
    });
  });

  test('runs, status, cancel and machines', async () => {
    const waiting = { run_id: 'r-1', state: 'queued', waiting: 'reserved by ada until 18:00' };
    nextResponses = [
      { body: { runs: [waiting, { run_id: 'r-2' }] } },
      { body: waiting },
      { body: { run_id: 'r-1', state: 'canceled' } },
      { body: { machines: [{ name: 'dgx' }, { name: 'evo' }] } },
    ];
    const runs = await call({ kind: 'test', limit: 1 });
    expect(runs.meta.action).toBe('runs');
    expect(runs.data.runs).toEqual([waiting]);
    expect((await call({ action: 'status', id: 'r-1' })).data.waiting).toBe('reserved by ada until 18:00');
    expect((await call({ action: 'cancel', id: 'r-1', reason: 'superseded' })).ok).toBe(true);
    expect((await call({ action: 'machines' })).data.count).toBe(2);
    expect(seen()).toEqual([
      'GET /v1/science/runs?kind=test&limit=1',
      'GET /v1/science/runs/r-1',
      'POST /v1/science/runs/r-1/cancel',
      'GET /v1/science/machines',
    ]);
    expect(sent(2)).toEqual({ reason: 'superseded' });
  });

  test('refuses bad arguments without a request', async () => {
    for (const args of [
      { action: 'run', command: 'make' },
      { action: 'run', kind: 'deploy', command: 'make' },
      { action: 'run', kind: 'build' },
      { action: 'run', kind: 'build', command: 'make', memory_gb: 1.5 },
      { action: 'run', kind: 'build', command: 'make', timeout_seconds: 0 },
      { action: 'status' },
      { action: 'cancel', id: '..' },
      { action: 'cancel', id: 'a/b' },
      { action: 'compare', baseline: 'only-one' },
      { action: 'candidates', subaction: 'create' },
      { action: 'runs', limit: 0 },
      { action: 'start', kind: 'run', body: { id: 'x' } },
      { action: 'start', body: {} },
      { action: 'lineage' },
      { action: 'lineage', id: '..' },
      { action: 'scientists' },
    ]) {
      expect((await call(args)).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });

  test('answers an old name with the new one in one line', async () => {
    for (const [old, now] of [
      ['jobs', 'use `runs`'], ['dispatch', 'use `run`'], ['schedule', 'use `run`'],
      ['search', 'use the `research` tool'], ['who', 'use `live`'], ['fleet', 'use `machines`'],
    ]) {
      const said: string = (await call({ action: old })).error.message;
      expect(said.startsWith(`science: no verb \`${old}\`; ${now}`)).toBe(true);
      expect(said).not.toContain('\n');
    }
    expect(recorded).toHaveLength(0);
  });
});

describe('science evidence', () => {
  test('studies, hypotheses, ledger, compare and correlate', async () => {
    await call({ action: 'studies', id: 'st-1' });
    await call({ action: 'studies', body: { id: 'st-1', title: 't', question: 'q' } });
    await call({ action: 'hypotheses' });
    await call({ action: 'hypotheses', body: { statement: 'a', null_hypothesis: 'b' } });
    await call({ action: 'ledger', body: { id: 'ev-1' } });
    await call({ action: 'compare', baseline: 'run-1', candidate: 'run-2' });
    await call({ action: 'correlate', benchmark: 'gpqa', baseline_model: 'zen7' });
    expect(seen()).toEqual([
      'GET /v1/science/studies?id=st-1',
      'POST /v1/science/studies',
      'GET /v1/science/hypotheses',
      'POST /v1/science/hypotheses',
      'POST /v1/research/evidence',
      'GET /v1/research/compare?a=run-1&b=run-2',
      'GET /v1/research/correlate?benchmark=gpqa&baseline_model=zen7',
    ]);
  });

  test('candidates: list, frontier, create, qualify, retract', async () => {
    await call({ action: 'candidates', project: 'zoo', family: 'zen' });
    await call({ action: 'candidates', subaction: 'frontier', project: 'zoo' });
    await call({ action: 'candidates', subaction: 'create', idempotency_key: 'idem-2', body: { family: 'zen' } });
    await call({ action: 'candidates', subaction: 'qualify', id: 'cand-2', body: { gate: 'mmlu-pro' } });
    await call({ action: 'candidates', subaction: 'retract', id: 'cand-2', body: { reason: 'regression' } });
    expect(seen()).toEqual([
      'GET /v1/research/candidates?project=zoo&family=zen',
      'GET /v1/research/candidates/frontier?project=zoo',
      'POST /v1/research/candidates',
      'POST /v1/research/candidates/cand-2/qualify',
      'POST /v1/research/candidates/cand-2/retract',
    ]);
    expect(recorded[2].headers['idempotency-key']).toBe('idem-2');
  });
});

describe('science records', () => {
  test('record and start file without dispatching', async () => {
    await call({
      action: 'record', kind: 'eval', study_id: 'st-1', benchmark: 'gpqa', completion: 'complete',
      body: { answered: 198, dispatch: true },
    });
    await call({ action: 'start', body: { id: 'exp-1', subject: 'zen' } });
    expect(seen()).toEqual(['POST /v1/science/runs', 'POST /v1/research/experiments']);
    expect(sent(0)).not.toHaveProperty('dispatch');
    expect(sent(0)).toMatchObject({ study_id: 'st-1', benchmark_id: 'gpqa', completion: 'complete', answered: 198 });
    expect(sent(1)).toEqual({ experiments: [{ id: 'exp-1', subject: 'zen' }], attempts: [] });
  });

  test('evidence, evaluations, lineage, claims and release status', async () => {
    for (const args of [
      { action: 'evidence', id: 'ev-1' },
      { action: 'evidence', body: { id: 'ev-2' } },
      { action: 'evaluations', benchmark: 'gpqa' },
      { action: 'lineage', id: 'ev-1' },
      { action: 'lineage', kind: 'experiment', id: 'exp-1' },
      { action: 'replicate' },
      { action: 'replicate', id: 'cl-1' },
      { action: 'release_status' },
      { action: 'release_status', kind: 'standard' },
    ]) {
      expect((await call(args)).ok).toBe(true);
    }
    expect(seen()).toEqual([
      'GET /v1/research/evidence/ev-1',
      'POST /v1/research/evidence',
      'GET /v1/research/evaluations?benchmark=gpqa',
      'GET /v1/research/evidence/ev-1/dependents',
      'GET /v1/research/experiments/exp-1/versions',
      'GET /v1/research/claims',
      'POST /v1/research/claims/cl-1/replicate',
      'GET /v1/research/decisions',
      'GET /v1/research/standard',
    ]);
  });

  test('scientists groups by declaration and live joins machines and runs', async () => {
    const by = JSON.stringify({
      schema: 'scientist/v1', agent_id: 'a', model: 'm', model_revision: '1', harness: 'h',
      harness_revision: '2', mcp_version: '3', protocol: 'p', trial: 't',
    });
    const row = (id: string, who: string) => ({ id, study: 's', benchmark: 'b', by: who });
    nextResponses = [{ body: { total: 2, data: [row('r-1', by), row('r-2', '')] } }];
    const grouped = await call({ action: 'scientists', study_id: 's', benchmark: 'b' });
    expect(grouped.data.groups).toHaveLength(1);
    expect(grouped.data.unattributed_run_ids).toEqual(['r-2']);
    expect(seen()).toEqual(['GET /v1/research/runs?benchmark=b']);

    recorded.length = 0;
    // The three reads race, so the stand-in answers each with the same body.
    const both = {
      scientists: [{ host: 'dgx' }],
      machines: [{ name: 'dgx', online: true }, { name: 'evo', online: false }],
      runs: [{ run_id: 'r-1' }],
    };
    nextResponses = [{ body: both }, { body: both }, { body: both }];
    const now = await call({ action: 'live' });
    expect(now.data.source).toBe('live');
    expect(now.data.machines.online).toBe(1);
    expect(now.data.runs).toEqual([{ run_id: 'r-1' }]);
    expect(seen().sort()).toEqual([
      'GET /v1/research/scientists/live',
      'GET /v1/science/machines',
      'GET /v1/science/runs',
    ]);
  });
});

describe('science auth', () => {
  test('returns NO_API_KEY without a request when unauthenticated', async () => {
    for (const k of ['HANZO_API_KEY', 'HANZO_USER_KEY', 'API_KEY', 'API_TOKEN', 'HANZO_TOKEN']) delete process.env[k];
    expect((await call({ action: 'runs' })).error.code).toBe('NO_API_KEY');
    expect(recorded).toHaveLength(0);
  });

  test('rereads the credential file and fails closed without it', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hanzo-science-cred-'));
    try {
      const cred = path.join(dir, 'run-credential');
      fs.writeFileSync(cred, 'tok-1\n');
      process.env.HANZO_API_KEY = 'sk-stale-must-not-be-used';
      process.env.HANZO_API_KEY_FILE = cred;
      expect((await call({ action: 'runs' })).ok).toBe(true);
      fs.writeFileSync(cred, 'tok-2\n');
      expect((await call({ action: 'runs' })).ok).toBe(true);
      fs.unlinkSync(cred);
      expect((await call({ action: 'runs' })).error.code).toBe('NO_API_KEY');
      expect(recorded.map((r) => r.headers['authorization'])).toEqual(['Bearer tok-1', 'Bearer tok-2']);
    } finally {
      delete process.env.HANZO_API_KEY_FILE;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
