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
import { needsLookup, resolveMachine } from '../../src/tools/research-queue.js';
import { researchTool } from '../../src/tools/research.js';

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

const DEV_A = `dev_${'a'.repeat(32)}`;
const DEV_B = `dev_${'b'.repeat(32)}`;
const SRC_C = `src_${'c'.repeat(32)}`;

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


describe('research run pages', () => {
  it('round trips an opaque cursor, filters and the whole envelope', async () => {
    const body = { data: [{ id: 'b' }], total: 4, next: 'opaque+next=', completion: { complete: 1, unknown: 3 } };
    nextResponses = [{ body }];
    const filters = {
      project: 'demo', study: 's/a', category: 'medium', metric: 'pass@1', view: 'summary',
      candidate: 'sha256:test', cursor: 'opaque+cursor/= &x',
      since: '2026-12-01T12:00:00+07:00', until: '2026-12-21T00:00:00Z',
      agent_model: 'model', mcp_client: 'cli', agent_harness: 'tool', experiment_group: 'pair',
    };
    const response = await researchTool.handler({ action: 'runs', ...filters, page_size: 1 });
    expect(parseEnvelope(response).data).toEqual(body);
    expect(recorded).toHaveLength(1);
    expect(recorded[0].method).toBe('GET');
    expect(recorded[0].pathname).toBe('/v1/research/runs');
    expect(Object.fromEntries(recorded[0].query)).toEqual({ ...filters, limit: '1' });
  });

  it('rejects ambiguous and invalid page controls without sending a request', async () => {
    for (const input of [{ limit: 201 }, { pageSize: 0 }, { cursor: ' ' }, { limit: 1, page_size: 2 }, { view: 'recent' }]) {
      const r = await researchTool.handler({ action: 'runs', ...input });
      expect(parseEnvelope(r).error?.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });

  it('accepts study_id and limit without changing actions other than runs', async () => {
    await researchTool.handler({ action: 'runs', study_id: 's', limit: 7 });
    expect(Object.fromEntries(recorded[0].query)).toEqual({ study: 's', limit: '7' });
    await researchTool.handler({ action: 'studies', study_id: 's', cursor: 'opaque' });
    expect(recorded[1].query.get('cursor')).toBeNull();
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

  test('rejects invalid subaction, legacy aliases, and missing required args without network calls', async () => {
    for (const args of [
      { action: 'candidates', subaction: 'invalid' },
      { action: 'candidates', subaction: 'ls' },
      { action: 'candidates', subaction: 'propose', body: { family: 'zen' } },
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
  test('machines, jobs (list by default, submit P1-P4, cancel) and schedule', async () => {
    nextResponses = [
      // 1. jobs (default list)
      {
        body: {
          activities: [
            {
              execution: { workflowId: 'job-1', runId: 'run-real-1' },
              status: 'ACTIVITY_TASK_STATE_STARTED',
              taskQueue: 'queue:spark.p1',
              startTime: '2026-12-01T00:00:00Z',
            },
          ],
        },
      },
      // 2. machines
      { body: { workers: [{ id: 'spark', status: 'RUNNING' }, { id: 'evo', status: 'RUNNING' }] } },
      // 3. submit targeted P1
      { body: { activityId: 'job-p1', taskQueue: 'queue:spark.p1' } },
      // 4. submit any-GPU P4
      { body: { activityId: 'job-p4', taskQueue: 'queue:any.p4' } },
      // 5. cancel -> POST cancel, the run id taken to be the job id
      { body: { activityId: 'job-1', runId: 'job-1', status: 'CANCELED' } },
      // 6. schedule (default list)
      { body: { schedules: [{ id: 'nightly-eval' }] } },
      // 7. schedule create
      { body: { id: 'hourly-bench', cron: '0 * * * *' } },
      // 8-11. one schedule: describe, pause, resume, delete
      { body: { id: 'hourly-bench' } },
      { body: {} },
      { body: {} },
      { body: {} },
    ];

    const listed = parseEnvelope(await researchTool.handler({ action: 'jobs' }));
    expect(listed.data).toEqual({
      namespace: 'runs',
      count: 1,
      fetched: 1,
      truncated: false,
      data: [{ id: 'job-1', runId: 'run-real-1', status: 'STARTED', queue: 'queue:spark.p1', startTime: '2026-12-01T00:00:00Z' }],
    });
    const machines = parseEnvelope(await researchTool.handler({ action: 'machines' }));
    expect(machines.data.count).toBe(2);
    expect(machines.data.data[1].id).toBe('evo');

    const sub1 = await researchTool.handler({
      action: 'jobs',
      subaction: 'submit',
      id: 'job-p1',
      target: DEV_A,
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
      'GET /v1/flow/namespaces/runs/activities',
      'GET /v1/fleet/workers',
      'POST /v1/flow/namespaces/runs/activities',
      'POST /v1/flow/namespaces/runs/activities',
      'POST /v1/flow/namespaces/runs/activities/job-1/job-1/cancel',
      'GET /v1/flow/namespaces/runs/schedules',
      'POST /v1/flow/namespaces/runs/schedules',
      'GET /v1/flow/namespaces/runs/schedules/hourly-bench',
      'POST /v1/flow/namespaces/runs/schedules/hourly-bench/pause',
      'POST /v1/flow/namespaces/runs/schedules/hourly-bench/unpause',
      'DELETE /v1/flow/namespaces/runs/schedules/hourly-bench',
    ]);

    const submitPayload = JSON.parse(recorded[2].body);
    expect(recorded[2].headers['idempotency-key']).toBe('idem-p1');
    expect(submitPayload).toEqual({
      activityId: 'job-p1',
      runId: 'job-p1',
      activityType: { name: 'hanzod.run' },
      taskQueue: `queue:${DEV_A}.p1`,
      startToCloseTimeout: '3600s',
      input: {
        command: 'uv run eval.py --suite gpqa',
        class: 'p1',
        target: DEV_A,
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

    expect(JSON.parse(recorded[4].body)).toEqual({ reason: 'superseded' });
    expect(JSON.parse(recorded[8].body)).toEqual({ note: 'maintenance' });

    for (const req of recorded) {
      expect(req.headers['authorization']).toBe('Bearer sk-ts-research');
    }
  });

  test('rejects invalid jobs and schedule subactions, retired words and invalid submit arguments without network calls', async () => {
    for (const args of [
      { action: 'queue' },
      { action: 'watch' },
      { action: 'jobs', subaction: 'bogus' },
      { action: 'jobs', subaction: 'watch' },
      { action: 'jobs', subaction: 'enqueue', command: 'echo hi' },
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

describe('research jobs views (summary, newest first)', () => {
  const ago = (secs: number) => new Date(Date.now() - secs * 1000).toISOString().replace(/\.\d+Z$/, 'Z');
  const job = (id: string, state: string, queue: string, startAgo: number, extra: Record<string, unknown> = {}) => ({
    attempt: 1,
    execution: { workflowId: id, runId: id },
    status: `ACTIVITY_TASK_STATE_${state}`,
    taskQueue: queue,
    startTime: ago(startAgo),
    type: { name: 'hanzod.run' },
    input: { command: 'SECRET-COMMAND --flag', study_id: 'st-1' },
    ...extra,
  });
  const text = (r: { content: Array<{ text?: string }> }) => r.content[0].text || '';

  test('list is newest first, filtered, limited, and carries no command', async () => {
    nextResponses = [
      {
        body: {
          activities: [
            job('a-old', 'FAILED', 'queue:host-a.p3', 86_400 * 3),
            job('b-new', 'SCHEDULED', 'queue:host-a.p4', 600),
          ],
          nextCursor: 'page2',
        },
      },
      { body: { activities: [job('c-mid', 'COMPLETED', 'queue:any.p3', 7200), job('d-gpu', 'COMPLETED', 'queue:org.host-b.p3', 3600)] } },
    ];
    const res = await researchTool.handler({ action: 'jobs', subaction: 'list' });
    const data = parseEnvelope(res).data;
    expect(data.data.map((j: any) => j.id)).toEqual(['b-new', 'd-gpu', 'c-mid', 'a-old']);
    expect(data.fetched).toBe(4);
    expect(data.truncated).toBe(false);
    expect(text(res)).not.toContain('SECRET-COMMAND');
    expect(recorded.map((r) => r.query.get('cursor'))).toEqual([null, 'page2']);
    expect(recorded[0].query.get('pageSize')).toBe('200');

    const filtered = async (extra: Record<string, unknown>) => {
      nextResponses = [
        {
          body: {
            activities: [
              job('a-old', 'FAILED', 'queue:host-a.p3', 86_400 * 3),
              job('b-new', 'SCHEDULED', 'queue:host-a.p4', 600),
              job('c-mid', 'COMPLETED', 'queue:any.p3', 7200),
              job('d-gpu', 'COMPLETED', 'queue:org.host-b.p3', 3600),
            ],
          },
        },
      ];
      const r = await researchTool.handler({ action: 'jobs', subaction: 'list', ...extra });
      return parseEnvelope(r).data.data.map((j: any) => j.id);
    };
    expect(await filtered({ limit: 2 })).toEqual(['b-new', 'd-gpu']);
    expect(await filtered({ status: 'completed' })).toEqual(['d-gpu', 'c-mid']);
    expect(await filtered({ queue: 'queue:any.p3' })).toEqual(['c-mid']);
    expect(await filtered({ since: '2h' })).toEqual(['b-new', 'd-gpu']);
    expect(await filtered({ study_id: 'nope' })).toEqual([]);
    expect(await filtered({ since: '2020-01-01' })).toHaveLength(4);
    expect(await filtered({ since: '2999-01-01T00:00:00Z' })).toEqual([]);

    // Only a span, a date or an RFC 3339 time: a bare number is not the year 2001.
    for (const since of ['7', '2001', 'soon', '2026-02-30', '12/01/2026', '2026-12-01 10:00']) {
      const r = await researchTool.handler({ action: 'jobs', subaction: 'list', since });
      expect(parseEnvelope(r).error.code).toBe('INVALID_ARGS');
      expect(parseEnvelope(r).error.message).toContain('since takes a span like 30m, 2h, 7d');
    }

    const bad = await researchTool.handler({ action: 'jobs', subaction: 'list', since: 'soon' });
    expect(parseEnvelope(bad).error.code).toBe('INVALID_ARGS');
    const zero = await researchTool.handler({ action: 'jobs', subaction: 'list', limit: 0 });
    expect(parseEnvelope(zero).error.code).toBe('INVALID_ARGS');
  });

  // `status` of a job id: the run lookup holds nothing for it, then the job is read.
  const notARun = { body: { data: [] } };
  const status = async (args: Record<string, unknown>) => {
    const res = await researchTool.handler({ action: 'status', id: 'job-1', ...args });
    return { res, answer: parseEnvelope(res).data };
  };

  test('lease tokens stay private and expired leases remain advisory for running jobs', async () => {
    const row = job('job-1', 'STARTED', 'queue:host-a.p4', 12, {
      lastHeartbeatTime: ago(10), leaseExpiry: ago(4), leaseToken: 'worker-secret', lease_token: 'worker-secret',
    });
    nextResponses = [{ body: { activities: [row] } }, { body: { activities: [row] } }, notARun, { body: row }];
    const jobs = await researchTool.handler({ action: 'jobs' });
    expect(parseEnvelope(jobs).data.data[0]).toMatchObject({ status: 'STARTED', stallReason: 'lease_expired', runId: 'job-1' });
    const raw = await researchTool.handler({ action: 'jobs', page_size: 1 });
    const full = await status({ full: true });
    for (const res of [jobs, raw, full.res]) {
      expect(res.isError).not.toBe(true);
      expect(text(res)).not.toContain('worker-secret');
    }
    nextResponses = [notARun, { body: row }];
    expect((await status({ run_id: 'not-this-run' })).res.isError).toBe(true);
    nextResponses = [{ body: { activities: [], hasMore: true } }];
    expect((await researchTool.handler({ action: 'jobs' })).isError).toBe(true);
  });

  test('queue reads use one served namespace, exact device lanes and a stable cursor', async () => {
    nextResponses = [
      { status: 404, body: { error: 'not found' } },
      { body: { activities: [
        job('a', 'STARTED', 'gpu:' + DEV_A, 5),
        job('b', 'STARTED', 'queue:' + DEV_A + '.another.p3', 4),
        job('c', 'STARTED', 'gpu:' + DEV_A + '2', 3, { input: { target_machine: DEV_A } }),
      ], nextCursor: 'page-2' } },
      { body: { activities: [
        job('d', 'STARTED', 'queue:org.' + DEV_A + '.p4', 2),
        job('e', 'STARTED', 'hanzod:' + DEV_A + '.high', 1),
      ] } },
    ];
    const r = await researchTool.handler({ action: 'jobs', target: DEV_A, status: 'running' });
    expect(parseEnvelope(r).data).toMatchObject({ namespace: 'gpu-jobs', count: 3, fetched: 5, truncated: false });
    expect(parseEnvelope(r).data.data.map((row: any) => row.id)).toEqual(['e', 'd', 'a']);
    expect(text(r)).not.toContain('SECRET-COMMAND');
    expect(recorded.map(({pathname}) => pathname)).toEqual([
      '/v1/flow/namespaces/runs/activities',
      '/v1/workflow/namespaces/gpu-jobs/activities',
      '/v1/workflow/namespaces/gpu-jobs/activities',
    ]);
    expect(recorded[2].query.get('cursor')).toBe('page-2');
  });

  test('queue reads reject mixed scopes and malformed responses, and report an incomplete cycle', async () => {
    for (const scope of [{ cursor: 'c', target: DEV_A }, { page_size: 0 }, { page_size: 1, study_id: 'x' }]) {
      const r = await researchTool.handler({ action: 'jobs', ...scope });
      expect(parseEnvelope(r).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
    for (const body of [{}, { data: [] }, { activities: [null] }, { activities: [], nextPageToken: 'x' }, { activities: [], nextCursor: 42 }]) {
      nextResponses = [{ body }];
      expect((await researchTool.handler({ action: 'jobs' })).isError).toBe(true);
    }
    nextResponses = Array.from({ length: 2 }, () => ({ body: { activities: [], nextCursor: 'a' } }));
    expect(parseEnvelope(await researchTool.handler({ action: 'jobs' })).data.truncated).toBe(true);
    expect(recorded).toHaveLength(7);
  });

  test('queue reads never fall back on refusals or a missing second page and never move a write', async () => {
    for (const status of [401, 402, 403, 429, 500, 502, 504]) {
      nextResponses = [{ status, body: { error: 'not found' } }];
      expect((await researchTool.handler({ action: 'jobs' })).isError).toBe(true);
    }
    expect(recorded).toHaveLength(7);
    nextResponses = [{ body: { activities: [], nextCursor: 'next' } }, { status: 404, body: { error: 'not found' } }];
    expect((await researchTool.handler({ action: 'jobs' })).isError).toBe(true);
    expect(recorded).toHaveLength(9);
    nextResponses = [{ status: 404, body: { error: 'not found' } }];
    const res = await researchTool.handler({ action: 'jobs', subaction: 'submit', target: 'any', command: 'echo x', memory_gb: 1 });
    expect(res.isError).toBe(true);
    expect(recorded).toHaveLength(10);
    expect(recorded.every((r) => r.pathname.startsWith('/v1/flow/'))).toBe(true);
  });

  test('queue reads resolve a job on its served namespace without silently switching a pinned run', async () => {
    const rec = job('job-1', 'STARTED', 'queue:host-a.p4', 8, { execution: { workflowId: 'job-1', runId: 'run-2' } });
    const missing = { status: 404, body: { error: 'not found' } };
    nextResponses = [notARun, missing, missing, { body: { activities: [rec] } }, { body: rec }];
    expect((await status({})).answer.data.id).toBe('job-1');
    expect(recorded[4].pathname).toBe('/v1/workflow/namespaces/gpu-jobs/activities/job-1/run-2');
    nextResponses = [notARun, missing, missing, { body: { activities: [rec] } }, missing];
    const pinned = await status({ run_id: 'run-1' });
    expect(pinned.answer?.kind).not.toBe('job');
    expect(recorded.slice(5).some((r) => r.pathname.endsWith('/job-1/run-2'))).toBe(false);
  });

  test('status of a job is a summary; full adds the command once; an unoffered job says how long it waited', async () => {
    const rec = job('job-1', 'SCHEDULED', 'queue:host-a.p4', 720, { result: { command: 'SECRET-COMMAND --flag', exit_code: 3 } });
    nextResponses = [notARun, { body: rec }];
    const { res: brief, answer } = await status({});
    expect(answer.kind).toBe('job');
    expect(answer.id).toBe('job-1');
    expect(text(brief)).not.toContain('SECRET-COMMAND');
    expect(answer.data).toMatchObject({ id: 'job-1', status: 'SCHEDULED', queue: 'queue:host-a.p4', exitCode: 3 });
    expect(answer.data.waiting).toMatch(/^not yet offered to a worker \(age 1[12]m\)$/);

    nextResponses = [notARun, { body: { ...rec, lastBusyReason: 'local_gpu_lock_held', deferCount: 2, notBefore: ago(-60) } }];
    const busy = (await status({})).answer.data;
    expect(busy).toMatchObject({ lastBusyReason: 'local_gpu_lock_held', deferCount: 2 });
    expect(busy.waiting).toBeUndefined();

    nextResponses = [notARun, { body: { ...rec, attempt: 2, failureCause: 'worker lost' } }];
    const retry = (await status({})).answer.data;
    expect(retry.waiting).toBeUndefined();

    // full is the complete raw activity: input.* and result.* both present.
    nextResponses = [notARun, { body: rec }];
    const full = (await status({ full: true })).answer.data;
    expect(full.input).toEqual({ command: 'SECRET-COMMAND --flag', study_id: 'st-1' });
    expect(full.result).toEqual({ command: 'SECRET-COMMAND --flag', exit_code: 3 });
    expect(full.execution.runId).toBe('job-1');
  });

  test('status of a run is the run lookup, and no job is read', async () => {
    const runs = { data: [{ id: 'job-1', completion: 'complete' }] };
    nextResponses = [{ body: runs }];
    const { answer } = await status({});
    expect(answer).toEqual(runs);
    expect(recorded.map((r) => r.pathname)).toEqual(['/v1/research/runs']);
  });

  test('cursor or page_size returns the server page untouched, for list', async () => {
    const page = { activities: [job('a', 'COMPLETED', 'queue:host-a.p3', 60)], nextCursor: 'n2' };
    nextResponses = [{ body: page }];
    const ls = parseEnvelope(await researchTool.handler({ action: 'jobs', subaction: 'list', page_size: 5 }));
    expect(ls.data).toEqual(page);
    expect(recorded).toHaveLength(1);
    expect(recorded[0].query.get('pageSize')).toBe('5');

    nextResponses = [{ body: page }];
    await researchTool.handler({ action: 'jobs', subaction: 'list', cursor: 'c1' });
    expect(recorded[1].query.get('cursor')).toBe('c1');
    expect(recorded[1].query.get('pageSize')).toBeNull();
  });

  test('a listing cut by the page cap says truncated with the real count', async () => {
    let i = 0;
    const prev = recorded.length;
    // 50 pages, each naming a new cursor: the cap ends it, not the server.
    nextResponses = Array.from({ length: 50 }, () => ({
      body: { activities: [job(`old-${i++}`, 'COMPLETED', 'queue:host-a.p3', 86_400)], nextCursor: `c${i}` },
    }));
    const data = parseEnvelope(await researchTool.handler({ action: 'jobs', subaction: 'list' })).data;
    expect(data.truncated).toBe(true);
    expect(data.fetched).toBe(50);
    expect(recorded.length - prev).toBe(50);
  });

  test('status of a job falls back to the run id when the activity id 404s', async () => {
    const rec = job('job-1', 'STARTED', 'queue:host-a.p3', 60);
    rec.execution.runId = 'run-9';
    nextResponses = [notARun, { status: 404, body: { error: 'not found' } }, { body: { activities: [rec] } }, { body: rec }];
    const { res, answer } = await status({});
    expect(res.isError).toBeFalsy();
    expect(answer.data.id).toBe('job-1');
    expect(recorded.map((r) => r.pathname)).toEqual([
      '/v1/research/runs',
      '/v1/flow/namespaces/runs/activities/job-1/job-1',
      '/v1/flow/namespaces/runs/activities',
      '/v1/flow/namespaces/runs/activities/job-1/run-9',
    ]);
  });
});

describe('research jobs submit artifact_paths', () => {
  test('passes a checked list through and refuses the rest without a network call', async () => {
    const submit = (extra: Record<string, unknown>) =>
      researchTool.handler({ action: 'jobs', subaction: 'submit', command: 'echo hi', memory_gb: 1, ...extra });
    expect((await submit({ artifact_paths: ['out/result.json', ' logs/run.txt '] })).isError).toBeFalsy();
    expect(JSON.parse(recorded[0].body).input.artifact_paths).toEqual(['out/result.json', 'logs/run.txt']);
    recorded.length = 0;
    const bad: unknown[] = [
      ['/etc/passwd'], ['../x'], ['a/../../x'], ['a\\..\\b'], ['C:\\x'], [''], [1], 'out/a',
      Array.from({ length: 17 }, (_, i) => `f${i}`),
    ];
    for (const artifact_paths of bad) {
      const res = await submit({ artifact_paths });
      expect(res.isError).toBe(true);
      expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    }
    expect((await submit({ artifact_paths: Array.from({ length: 16 }, (_, i) => `f${i}`) })).isError).toBeFalsy();
    expect(recorded).toHaveLength(1);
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

describe('machine names resolve to device ids', () => {
  const devices = [
    { name: 'alpha', id: DEV_A, state: 'online' },
    { name: 'Beta', id: DEV_B, state: 'online' },
  ];
  const submit = (target?: string) =>
    researchTool.handler({ action: 'jobs', subaction: 'submit', command: 'echo hi', memory_gb: 8, target });
  const paths = () => recorded.map((r) => `${r.method} ${r.pathname}`);

  test('resolveMachine: pass-through, name, case, .local, no match, ambiguous', () => {
    expect(needsLookup('any')).toBe(false);
    expect(needsLookup(DEV_A)).toBe(false);
    expect(needsLookup(SRC_C)).toBe(false);
    expect(needsLookup('alpha')).toBe(true);
    expect(resolveMachine('any', [])).toEqual({ ok: true, value: 'any' });
    expect(resolveMachine(DEV_B, [])).toEqual({ ok: true, value: DEV_B });
    expect(resolveMachine('alpha', devices)).toEqual({ ok: true, value: DEV_A });
    expect(resolveMachine('BETA', devices)).toEqual({ ok: true, value: DEV_B });
    expect(resolveMachine('alpha.local', devices)).toEqual({ ok: true, value: DEV_A });
    expect(resolveMachine('beta', [{ name: 'beta.local', id: DEV_B }])).toEqual({ ok: true, value: DEV_B });
    const none = resolveMachine('gamma', devices);
    expect(none).toEqual({ ok: false, error: expect.stringContaining('known machines: alpha, Beta') });
    const twice = resolveMachine('alpha', [...devices, { name: 'alpha.local', id: SRC_C }]);
    expect(twice).toEqual({ ok: false, error: expect.stringContaining(`${DEV_A}, ${SRC_C}`) });
  });

  test('submit passes ids and any through without asking the devices API', async () => {
    for (const target of [DEV_A, SRC_C, 'any', undefined]) {
      recorded.length = 0;
      expect((await submit(target)).isError).toBeFalsy();
      expect(paths()).toEqual(['POST /v1/flow/namespaces/runs/activities']);
    }
    expect(JSON.parse(recorded[0].body).taskQueue).toBe('queue:any.p2');
  });

  test('submit resolves a name, and name.local, to the device id queue', async () => {
    for (const target of ['alpha', 'ALPHA.local']) {
      recorded.length = 0;
      nextResponses = [{ body: { devices } }, { body: { activityId: 'j' } }];
      expect((await submit(target)).isError).toBeFalsy();
      expect(paths()).toEqual(['GET /v1/devices', 'POST /v1/flow/namespaces/runs/activities']);
      const sent = JSON.parse(recorded[1].body);
      expect(sent.taskQueue).toBe(`queue:${DEV_A}.p2`);
      expect(sent.input.target).toBe(DEV_A);
    }
  });

  test('submit refuses an unknown name listing the known ones, and never posts', async () => {
    nextResponses = [{ body: { devices } }];
    const res = await submit('gamma');
    expect(res.isError).toBe(true);
    const err = parseEnvelope(res).error;
    expect(err.code).toBe('INVALID_ARGS');
    expect(err.message).toContain('known machines: alpha, Beta');
    expect(paths()).toEqual(['GET /v1/devices']);
  });

  test('submit refuses an ambiguous name listing the candidate ids, and never posts', async () => {
    nextResponses = [{ body: { devices: [...devices, { name: 'alpha.local', id: SRC_C }] } }];
    const res = await submit('alpha');
    expect(res.isError).toBe(true);
    expect(parseEnvelope(res).error.message).toContain(`${DEV_A}, ${SRC_C}`);
    expect(paths()).toEqual(['GET /v1/devices']);
  });

  test('jobs list resolves a name to the id the queue carries', async () => {
    const job = (id: string, queue: string) => ({ execution: { workflowId: id, runId: id }, status: 'ACTIVITY_TASK_STATE_STARTED', taskQueue: queue });
    nextResponses = [
      { body: { devices } },
      { body: { activities: [job('on-a', `queue:${DEV_A}.p1`), job('on-b', `queue:${DEV_B}.p1`)] } },
    ];
    const res = await researchTool.handler({ action: 'jobs', subaction: 'list', target: 'alpha' });
    expect(parseEnvelope(res).data.data.map((j: any) => j.id)).toEqual(['on-a']);
  });

  test('schedule create resolves the machine in taskQueue and passes any through', async () => {
    nextResponses = [{ body: { devices } }, { body: {} }];
    const body = { id: 's', cron: '0 * * * *', taskQueue: 'queue:beta.local.p3' };
    expect((await researchTool.handler({ action: 'schedule', subaction: 'create', body })).isError).toBeFalsy();
    expect(JSON.parse(recorded[1].body).taskQueue).toBe(`queue:${DEV_B}.p3`);

    recorded.length = 0;
    nextResponses = [{ body: { devices } }];
    const bad = await researchTool.handler({ action: 'schedule', subaction: 'create', body: { ...body, taskQueue: 'queue:gamma.p3' } });
    expect(bad.isError).toBe(true);
    expect(paths()).toEqual(['GET /v1/devices']);
  });
});
