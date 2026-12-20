/**
 * Unit tests for canonical `research` tool (#17):
 *   - Model Zoo `candidates` (list, frontier, create, qualify, retract + project/family filters)
 *   - Paired run `compare` (baseline/candidate)
 *   - Unified fleet GPU `machines`, `jobs` (list, cancel with runId resolution, submit P1-P4) and `schedule`
 *   - Invalid subaction/argument validation, auth & org header propagation, and 19-tool canonical surface
 */

import { describe, test, expect, beforeAll, afterAll, beforeEach } from '@jest/globals';
import * as fs from 'node:fs';
import * as http from 'http';
import * as os from 'node:os';
import * as path from 'node:path';
import { AddressInfo } from 'net';
import { researchTool, RESEARCH_ACTIONS } from '../../src/tools/research.js';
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
  process.env.HANZO_API_KEY = 'sk-ts-research';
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
  process.env.HANZO_API_KEY = 'sk-ts-research';
  delete process.env.HANZO_ORG;
});


describe('canonical research tool surface', () => {
  test('preserves exact 19 canonical tools and exposes candidates, compare, jobs actions', () => {
    expect(CANONICAL_TOOL_NAMES).toHaveLength(19);
    expect(CANONICAL_TOOL_NAMES).toContain('research');
    expect(RESEARCH_ACTIONS).toContain('candidates');
    expect(RESEARCH_ACTIONS).toContain('compare');
    expect(RESEARCH_ACTIONS).toContain('machines');
    expect(RESEARCH_ACTIONS).toContain('jobs');
    expect(RESEARCH_ACTIONS).toContain('schedule');
    expect(RESEARCH_ACTIONS).not.toContain('queue');
    expect(RESEARCH_ACTIONS).toContain('dispatch');
    expect(RESEARCH_ACTIONS).toContain('cancel');
    expect(researchTool.inputSchema.properties.action.enum).toEqual(
      expect.arrayContaining(['candidates', 'compare', 'machines', 'jobs', 'schedule', 'dispatch', 'cancel']),
    );
  });
});

describe('research action=candidates (Model Zoo lineage & frontier)', () => {
  test('supports list, frontier, create, qualify, and retract with project/family filters and auth', async () => {
    process.env.HANZO_ORG = 'hanzo-lab';
    nextResponses = [
      { body: { candidates: [{ id: 'cand-1', family: 'zen' }] } },
      { body: { frontier: [{ id: 'cand-1', pareto: true }] } },
      { body: { id: 'cand-2', status: 'proposed' } },
      { body: { id: 'cand-2', status: 'qualified' } },
      { body: { id: 'cand-2', status: 'retracted' } },
    ];

    const listRes = await researchTool.handler({ action: 'candidates', project: 'zoo', family: 'zen' });
    expect(listRes.isError).toBeFalsy();
    expect(parseEnvelope(listRes).ok).toBe(true);

    const frontierRes = await researchTool.handler({
      action: 'candidates',
      subaction: 'frontier',
      project: 'zoo',
      family: 'zen',
    });
    expect(frontierRes.isError).toBeFalsy();
    expect(parseEnvelope(frontierRes).data.frontier[0].pareto).toBe(true);

    const createRes = await researchTool.handler({
      action: 'candidates',
      subaction: 'create',
      idempotency_key: 'idem-cand-2',
      body: { family: 'zen', parent_id: 'cand-1', checkpoint: 'ckpt-2' },
    });
    expect(createRes.isError).toBeFalsy();

    const qualifyRes = await researchTool.handler({
      action: 'candidates',
      subaction: 'qualify',
      id: 'cand-2',
      body: { gate: 'mmlu-pro' },
    });
    expect(qualifyRes.isError).toBeFalsy();

    const retractRes = await researchTool.handler({
      action: 'candidates',
      subaction: 'retract',
      id: 'cand-2',
      body: { reason: 'regression' },
    });
    expect(retractRes.isError).toBeFalsy();

    expect(recorded).toHaveLength(5);
    expect(recorded[0].method).toBe('GET');
    expect(recorded[0].pathname).toBe('/v1/research/candidates');
    expect(recorded[0].query.get('project')).toBe('zoo');
    expect(recorded[0].query.get('family')).toBe('zen');

    expect(recorded[1].method).toBe('GET');
    expect(recorded[1].pathname).toBe('/v1/research/candidates/frontier');
    expect(recorded[1].query.get('project')).toBe('zoo');
    expect(recorded[1].query.get('family')).toBe('zen');

    expect(recorded[2].method).toBe('POST');
    expect(recorded[2].pathname).toBe('/v1/research/candidates');
    expect(recorded[2].headers['idempotency-key']).toBe('idem-cand-2');
    expect(JSON.parse(recorded[2].body)).toEqual({ family: 'zen', parent_id: 'cand-1', checkpoint: 'ckpt-2' });

    expect(recorded[3].method).toBe('POST');
    expect(recorded[3].pathname).toBe('/v1/research/candidates/cand-2/qualify');
    expect(JSON.parse(recorded[3].body)).toEqual({ gate: 'mmlu-pro' });

    expect(recorded[4].method).toBe('POST');
    expect(recorded[4].pathname).toBe('/v1/research/candidates/cand-2/retract');
    expect(JSON.parse(recorded[4].body)).toEqual({ reason: 'regression' });

    for (const req of recorded) {
      expect(req.headers['authorization']).toBe('Bearer sk-ts-research');
      expect(req.headers['x-org-id']).toBe('hanzo-lab');
    }
  });

  test('rejects invalid subaction and missing required args without network calls', async () => {
    for (const args of [
      { action: 'candidates', subaction: 'invalid' },
      { action: 'candidates', subaction: 'create' },
      { action: 'candidates', subaction: 'qualify' },
      { action: 'candidates', subaction: 'retract' },
    ]) {
      const res = await researchTool.handler(args);
      expect(res.isError).toBe(true);
      expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });
});

describe('research action=compare (paired run delta comparison)', () => {
  test('takes baseline and candidate with optional project', async () => {
    nextResponses = [
      { body: { comparable: true, deltas: [{ metric: 'acc', delta: 0.05 }] } },
      { body: { comparable: true, deltas: [] } },
    ];

    const r1 = await researchTool.handler({
      action: 'compare',
      baseline: 'run-base-1',
      candidate: 'run-cand-2',
      project: 'zen5',
    });
    expect(r1.isError).toBeFalsy();
    expect(parseEnvelope(r1).meta.action).toBe('compare');

    const r2 = await researchTool.handler({
      action: 'compare',
      baseline: 'run-a',
      candidate: 'run-b',
    });
    expect(r2.isError).toBeFalsy();

    expect(recorded).toHaveLength(2);
    expect(recorded[0].method).toBe('GET');
    expect(recorded[0].pathname).toBe('/v1/research/compare');
    expect(recorded[0].query.get('a')).toBe('run-base-1');
    expect(recorded[0].query.get('b')).toBe('run-cand-2');
    expect(recorded[0].query.get('project')).toBe('zen5');

    expect(recorded[1].pathname).toBe('/v1/research/compare');
    expect(recorded[1].query.get('a')).toBe('run-a');
    expect(recorded[1].query.get('b')).toBe('run-b');
    expect(recorded[1].query.get('project')).toBeNull();
  });

  test('fails with INVALID_ARGS when either run ID is missing', async () => {
    const res = await researchTool.handler({ action: 'compare', baseline: 'run-only' });
    expect(res.isError).toBe(true);
    expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    expect(recorded).toHaveLength(0);
  });
});

describe('research actions machines, jobs and schedule (unified fleet GPU queue & scheduler)', () => {
  test('machines, jobs (list by default, submit P1-P4, cancel resolving runId) and schedule', async () => {
    nextResponses = [
      // 1. jobs (default list)
      { body: { activities: [{ activityId: 'job-1', runId: 'run-real-1' }] } },
      // 2. machines
      { body: { workers: [{ id: 'spark', status: 'RUNNING' }, { id: 'evo', status: 'RUNNING' }] } },
      // 3. submit targeted P1
      { body: { activityId: 'job-p1', taskQueue: 'queue:spark.p1' } },
      // 4. submit any-GPU P4
      { body: { activityId: 'job-p4', taskQueue: 'queue:any.p4' } },
      // 5. cancel -> list to resolve runId
      { body: { activities: [{ activityId: 'job-1', runId: 'run-real-1' }] } },
      // 6. cancel -> POST cancel
      { body: { activityId: 'job-1', runId: 'run-real-1', status: 'CANCELED' } },
      // 7. schedule (default list)
      { body: { schedules: [{ id: 'nightly-eval' }] } },
      // 8. schedule create
      { body: { id: 'hourly-bench', cron: '0 * * * *' } },
      // 9-12. one schedule: describe, pause, resume, delete
      { body: { id: 'hourly-bench' } },
      { body: {} },
      { body: {} },
      { body: {} },
    ];

    const listed = parseEnvelope(await researchTool.handler({ action: 'jobs' }));
    expect(listed.data).toEqual({
      namespace: 'gpu-jobs',
      count: 1,
      data: [{ activityId: 'job-1', runId: 'run-real-1' }],
    });
    const machines = parseEnvelope(await researchTool.handler({ action: 'machines' }));
    expect(machines.data.count).toBe(2);
    expect(machines.data.data[1].id).toBe('evo');

    const sub1 = await researchTool.handler({
      action: 'jobs',
      subaction: 'submit',
      id: 'job-p1',
      target: 'spark',
      class: 'p1',
      command: 'uv run eval.py --suite gpqa',
      required_backend: 'cuda',
      memory_gb: 96,
      disk_gb: 200,
      max_compute_seconds: 3600,
      candidate_id: 'cand-42',
      study_id: 'study-7',
      benchmark: 'gpqa',
      sync_cloud: true,
      idempotency_key: 'idem-p1',
    });
    expect(sub1.isError).toBeFalsy();

    const sub2 = await researchTool.handler({
      action: 'jobs',
      subaction: 'submit',
      id: 'job-p4',
      class: 'p4',
      command: 'python sweep.py',
      memory_gb: 8,
    });
    expect(sub2.isError).toBeFalsy();

    const cancelRes = await researchTool.handler({
      action: 'jobs',
      subaction: 'cancel',
      id: 'job-1',
      reason: 'superseded',
    });
    expect(cancelRes.isError).toBeFalsy();

    expect((await researchTool.handler({ action: 'schedule' })).isError).toBeFalsy();
    expect(
      (
        await researchTool.handler({
          action: 'schedule',
          subaction: 'create',
          body: { id: 'hourly-bench', cron: '0 * * * *', taskQueue: 'queue:any.p4' },
        })
      ).isError,
    ).toBeFalsy();
    for (const subaction of ['describe', 'pause', 'resume', 'delete']) {
      const res = await researchTool.handler({ action: 'schedule', subaction, id: 'hourly-bench', reason: 'maintenance' });
      expect(res.isError).toBeFalsy();
    }

    expect(recorded.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'GET /v1/workflow/namespaces/gpu-jobs/activities',
      'GET /v1/compute/fleet/workers',
      'POST /v1/workflow/namespaces/gpu-jobs/activities',
      'POST /v1/workflow/namespaces/gpu-jobs/activities',
      'GET /v1/workflow/namespaces/gpu-jobs/activities',
      'POST /v1/workflow/namespaces/gpu-jobs/activities/job-1/run-real-1/cancel',
      'GET /v1/workflow/namespaces/gpu-jobs/schedules',
      'POST /v1/workflow/namespaces/gpu-jobs/schedules',
      'GET /v1/workflow/namespaces/gpu-jobs/schedules/hourly-bench',
      'POST /v1/workflow/namespaces/gpu-jobs/schedules/hourly-bench/pause',
      'POST /v1/workflow/namespaces/gpu-jobs/schedules/hourly-bench/unpause',
      'DELETE /v1/workflow/namespaces/gpu-jobs/schedules/hourly-bench',
    ]);

    const submitPayload = JSON.parse(recorded[2].body);
    expect(recorded[2].headers['idempotency-key']).toBe('idem-p1');
    expect(submitPayload).toEqual({
      activityId: 'job-p1',
      runId: 'job-p1',
      activityType: { name: 'hanzod.run' },
      taskQueue: 'queue:spark.p1',
      startToCloseTimeout: '3600s',
      input: {
        command: 'uv run eval.py --suite gpqa',
        class: 'p1',
        target: 'spark',
        required_backend: 'cuda',
        memory_gb: 96,
        disk_gb: 200,
        max_compute_seconds: 3600,
        candidate_id: 'cand-42',
        study_id: 'study-7',
        benchmark: 'gpqa',
        sync_cloud: true,
      },
    });

    const anyPayload = JSON.parse(recorded[3].body);
    expect(anyPayload.taskQueue).toBe('queue:any.p4');
    expect(anyPayload.input.command).toBe('python sweep.py');

    expect(JSON.parse(recorded[5].body)).toEqual({ reason: 'superseded' });
    expect(JSON.parse(recorded[9].body)).toEqual({ note: 'maintenance' });

    for (const req of recorded) {
      expect(req.headers['authorization']).toBe('Bearer sk-ts-research');
    }
  });

  test('rejects invalid jobs and schedule subactions, retired words and invalid submit arguments without network calls', async () => {
    for (const args of [
      { action: 'queue' },
      { action: 'jobs', subaction: 'bogus' },
      { action: 'jobs', subaction: 'get', id: 'job-1' },
      { action: 'jobs', subaction: 'ls' },
      { action: 'jobs', subaction: 'cancel' },
      { action: 'schedule', subaction: 'bogus' },
      { action: 'schedule', subaction: 'describe' },
      { action: 'dispatch', subaction: 'cancel', id: 'x', kind: 'bench', command: 'echo hi' },
      { action: 'jobs', subaction: 'submit', class: 'p9', command: 'echo hi' },
      { action: 'jobs', subaction: 'submit', class: 'p1' },
      { action: 'jobs', subaction: 'submit', command: 'echo hi', max_compute_seconds: 0 },
      { action: 'jobs', subaction: 'submit', command: 'echo hi', target: '../bad' },
      { action: 'jobs', subaction: 'submit', command: 'echo hi' },
      { action: 'jobs', subaction: 'submit', command: 'echo hi', memory_gb: 1.5 },
      { action: 'jobs', subaction: 'submit', command: 'echo hi', kind: 'hanzod.run' },
    ]) {
      const res = await researchTool.handler(args);
      expect(res.isError).toBe(true);
      expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });
});

describe('research jobs submit activity type', () => {
  test('defaults to hanzod.run and keeps an explicit kind without requiring memory_gb', async () => {
    process.env.HANZO_API_KEY = 'sk-ts-research';
    recorded.length = 0;
    expect((await researchTool.handler({ action: 'jobs', subaction: 'submit', command: 'echo hi', memory_gb: 4 })).isError).toBeFalsy();
    expect((await researchTool.handler({ action: 'jobs', subaction: 'submit', command: 'echo hi', kind: 'echo' })).isError).toBeFalsy();
    expect(JSON.parse(recorded[0].body).activityType).toEqual({ name: 'hanzod.run' });
    expect(JSON.parse(recorded[1].body).activityType).toEqual({ name: 'echo' });
  });
});

describe('research auth enforcement', () => {
  test('returns NO_API_KEY without network call when unauthenticated', async () => {
    delete process.env.HANZO_API_KEY;
    delete process.env.HANZO_USER_KEY;
    delete process.env.API_KEY;
    delete process.env.API_TOKEN;
    delete process.env.HANZO_TOKEN;

    const res = await researchTool.handler({ action: 'jobs' });
    expect(res.isError).toBe(true);
    expect(parseEnvelope(res).error.code).toBe('NO_API_KEY');
    expect(recorded).toHaveLength(0);
  });

  test('rereads HANZO_API_KEY_FILE on atomic rotation and fails closed when missing or whitespace-only', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hanzo-research-cred-'));
    try {
      const credFile = path.join(dir, 'run-credential');
      fs.writeFileSync(credFile, 'tok-research-1\n');
      process.env.HANZO_API_KEY = 'sk-stale-must-not-be-used';
      process.env.HANZO_API_KEY_FILE = credFile;

      nextResponses = [
        {
          body: {
            id: 'disp-rot-1',
            scheduler_id: 'sched-1',
            ledger_receipt_id: 'rcpt-1',
            ledger_receipt_sha256: 'abc123',
            status: 'queued',
            budget_micro_usd: 500000,
            timeout_seconds: 900,
            deduplicated: false,
          },
        },
        { body: { id: 'disp-rot-1', status: 'cancelled' } },
      ];

      const r1 = await researchTool.handler({
        action: 'dispatch',
        kind: 'test',
        repo: 'hanzoai/mcp',
        command: 'pnpm test',
        budget_micro_usd: 500000,
      });
      expect(r1.isError).toBeFalsy();

      const nextFile = path.join(dir, 'run-credential.next');
      fs.writeFileSync(nextFile, 'tok-research-2\n');
      fs.renameSync(nextFile, credFile);

      const r2 = await researchTool.handler({
        action: 'cancel',
        id: 'disp-rot-1',
      });
      expect(r2.isError).toBeFalsy();

      fs.writeFileSync(credFile, '   \n\t ');
      const rWs = await researchTool.handler({
        action: 'dispatch',
        kind: 'test',
        repo: 'hanzoai/mcp',
        command: 'pnpm test',
      });
      expect(rWs.isError).toBe(true);
      expect(parseEnvelope(rWs).error.code).toBe('NO_API_KEY');
      expect(parseEnvelope(rWs).error.message).toContain('empty');

      fs.unlinkSync(credFile);
      const rMissing = await researchTool.handler({
        action: 'dispatch',
        kind: 'test',
        repo: 'hanzoai/mcp',
        command: 'pnpm test',
      });
      expect(rMissing.isError).toBe(true);
      expect(parseEnvelope(rMissing).error.code).toBe('NO_API_KEY');
      expect(parseEnvelope(rMissing).error.message).toContain('cannot read run credential file');

      expect(recorded).toHaveLength(2);
      expect(recorded[0].headers['authorization']).toBe('Bearer tok-research-1');
      expect(recorded[1].headers['authorization']).toBe('Bearer tok-research-2');
    } finally {
      delete process.env.HANZO_API_KEY_FILE;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe('research action=dispatch & action=cancel (managed Science dispatch)', () => {
  test('forwards dispatch payload to POST /v1/research/dispatch and cancel to POST /v1/research/dispatch/{id}/cancel', async () => {
    nextResponses = [
      {
        body: {
          id: 'disp-101',
          scheduler_id: 'sched-99',
          ledger_receipt_id: 'rcpt-42',
          ledger_receipt_sha256: 'deadbeef0123456789',
          status: 'queued',
          budget_micro_usd: 500000,
          timeout_seconds: 900,
          deduplicated: false,
        },
      },
      { body: { id: 'disp-101', status: 'cancelled' } },
    ];

    const dispatched = await researchTool.handler({
      action: 'dispatch',
      kind: 'bench',
      repo: 'hanzoai/mcp',
      ref: 'main',
      command: 'cargo test -j 4',
      study_id: 'study-p0',
      experiment_id: 'exp-p0',
      budget_micro_usd: 500000,
      timeout_seconds: 900,
      idempotency_key: 'idem-disp-101',
    });
    expect(dispatched.isError).toBeFalsy();
    const dispEnv = parseEnvelope(dispatched);
    expect(dispEnv.ok).toBe(true);
    expect(dispEnv.meta.action).toBe('dispatch');
    expect(dispEnv.data).toMatchObject({
      id: 'disp-101',
      scheduler_id: 'sched-99',
      ledger_receipt_id: 'rcpt-42',
      ledger_receipt_sha256: 'deadbeef0123456789',
      deduplicated: false,
    });

    const cancelled = await researchTool.handler({
      action: 'cancel',
      id: 'disp-101',
      reason: 'budget exceeded',
    });
    expect(cancelled.isError).toBeFalsy();
    expect(parseEnvelope(cancelled).meta.action).toBe('cancel');

    // `cancel` is the one way: a dispatch with a subaction is refused and sends nothing.
    const cancelledSub = await researchTool.handler({
      action: 'dispatch',
      subaction: 'cancel',
      id: 'disp-102',
      kind: 'bench',
      command: 'echo hi',
    });
    expect(cancelledSub.isError).toBe(true);
    expect(parseEnvelope(cancelledSub).error.message).toContain('use the `cancel` action');

    expect(recorded).toHaveLength(2);
    expect(recorded[0].method).toBe('POST');
    expect(recorded[0].pathname).toBe('/v1/research/dispatch');
    expect(recorded[0].headers['idempotency-key']).toBe('idem-disp-101');
    expect(JSON.parse(recorded[0].body)).toEqual({
      kind: 'bench',
      repo: 'hanzoai/mcp',
      ref: 'main',
      command: 'cargo test -j 4',
      study_id: 'study-p0',
      experiment_id: 'exp-p0',
      budget_micro_usd: 500000,
      timeout_seconds: 900,
      idempotency_key: 'idem-disp-101',
    });

    expect(recorded[1].method).toBe('POST');
    expect(recorded[1].pathname).toBe('/v1/research/dispatch/disp-101/cancel');
    expect(JSON.parse(recorded[1].body)).toEqual({ reason: 'budget exceeded' });
  });

  test('rejects invalid dispatch/cancel arguments without issuing network calls', async () => {
    for (const args of [
      { action: 'dispatch', kind: 'invalid', command: 'echo hi' },
      { action: 'dispatch', kind: 'test' },
      { action: 'dispatch', kind: 'test', command: 'echo hi', budget_micro_usd: 0 },
      { action: 'dispatch', kind: 'test', command: 'echo hi', budget_micro_usd: -10 },
      { action: 'dispatch', kind: 'test', command: 'echo hi', timeout_seconds: 0 },
      { action: 'cancel' },
      { action: 'cancel', id: '../escape' },
    ]) {
      const res = await researchTool.handler(args);
      expect(res.isError).toBe(true);
      expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });
});
