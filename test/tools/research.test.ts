/**
 * Unit tests for canonical `research` tool (#17):
 *   - Model Zoo `candidates` (list, frontier, create, qualify, retract + project/family filters)
 *   - Paired run `compare` (baseline/candidate & run_a/run_b)
 *   - Unified fleet GPU `queue` (ls, fleet, get with runId resolution, submit P1-P4, cancel, schedules/schedule)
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
  test('preserves exact 19 canonical tools and exposes candidates, compare, queue actions', () => {
    expect(CANONICAL_TOOL_NAMES).toHaveLength(19);
    expect(CANONICAL_TOOL_NAMES).toContain('research');
    expect(RESEARCH_ACTIONS).toContain('candidates');
    expect(RESEARCH_ACTIONS).toContain('compare');
    expect(RESEARCH_ACTIONS).toContain('queue');
    expect(RESEARCH_ACTIONS).toContain('dispatch');
    expect(RESEARCH_ACTIONS).toContain('cancel');
    expect(researchTool.inputSchema.properties.action.enum).toEqual(
      expect.arrayContaining(['candidates', 'compare', 'queue', 'dispatch', 'cancel']),
    );
    expect(researchTool.description).toContain('/v1/science');
    expect(researchTool.description).toContain('/v1/fleet');
    expect(researchTool.description).not.toContain('/v1/workflow');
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
  test('accepts baseline/candidate and run_a/run_b with optional project', async () => {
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
      run_a: 'run-a',
      run_b: 'run-b',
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

describe('research action=queue (unified fleet GPU queue & scheduler)', () => {
  test('supports ls (default), fleet, get, submit (P1-P4), cancel, and schedules/schedule', async () => {
    nextResponses = [
      // 1. default ls
      { body: { activities: [] } },
      // 2. fleet
      { body: { activities: [] } },
      // 3. get -> the record, by id
      { body: { execution: { workflowId: 'job-1', runId: 'job-1' }, status: 'ACTIVITY_TASK_STATE_STARTED' } },
      // 4. submit targeted P1
      { body: { activityId: 'job-p1', taskQueue: 'queue:spark.p1' } },
      // 5. submit any-GPU P4
      { body: { activityId: 'job-p4', taskQueue: 'queue:any.p4' } },
      // 6. cancel -> POST cancel
      { body: { activityId: 'job-1', runId: 'job-1', status: 'CANCELED' } },
      // 7. schedules list
      { body: { schedules: [{ id: 'nightly-eval' }] } },
      // 8. schedule create
      { body: { id: 'hourly-bench', cron: '0 * * * *' } },
    ];

    expect((await researchTool.handler({ action: 'queue' })).isError).toBeFalsy();
    expect((await researchTool.handler({ action: 'queue', subaction: 'fleet' })).isError).toBeFalsy();

    const got = await researchTool.handler({ action: 'queue', subaction: 'get', id: 'job-1' });
    expect(got.isError).toBeFalsy();
    expect(parseEnvelope(got).data.id).toBe('job-1');

    const sub1 = await researchTool.handler({
      action: 'queue',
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
      action: 'queue',
      subaction: 'submit',
      id: 'job-p4',
      class: 'p4',
      command: 'python sweep.py',
      memory_gb: 8,
    });
    expect(sub2.isError).toBeFalsy();

    const cancelRes = await researchTool.handler({
      action: 'queue',
      subaction: 'cancel',
      id: 'job-1',
      reason: 'superseded',
    });
    expect(cancelRes.isError).toBeFalsy();

    expect((await researchTool.handler({ action: 'queue', subaction: 'schedules' })).isError).toBeFalsy();
    expect(
      (
        await researchTool.handler({
          action: 'queue',
          subaction: 'schedule',
          body: { id: 'hourly-bench', cron: '0 * * * *', taskQueue: 'queue:any.p4' },
        })
      ).isError,
    ).toBeFalsy();

    expect(recorded.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'GET /v1/workflow/namespaces/gpu-jobs/activities',
      'GET /v1/compute/fleet/workers',
      'GET /v1/workflow/namespaces/gpu-jobs/activities/job-1/job-1',
      'POST /v1/workflow/namespaces/gpu-jobs/activities',
      'POST /v1/workflow/namespaces/gpu-jobs/activities',
      'POST /v1/workflow/namespaces/gpu-jobs/activities/job-1/job-1/cancel',
      'GET /v1/workflow/namespaces/gpu-jobs/schedules',
      'POST /v1/workflow/namespaces/gpu-jobs/schedules',
    ]);

    const submitPayload = JSON.parse(recorded[3].body);
    expect(recorded[3].headers['idempotency-key']).toBe('idem-p1');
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

    const anyPayload = JSON.parse(recorded[4].body);
    expect(anyPayload.taskQueue).toBe('queue:any.p4');
    expect(anyPayload.input.command).toBe('python sweep.py');

    expect(JSON.parse(recorded[5].body)).toEqual({ reason: 'superseded' });

    for (const req of recorded) {
      expect(req.headers['authorization']).toBe('Bearer sk-ts-research');
    }
  });

  test('rejects invalid queue subactions and invalid submit arguments without network calls', async () => {
    for (const args of [
      { action: 'queue', subaction: 'bogus' },
      { action: 'queue', subaction: 'get' },
      { action: 'queue', subaction: 'cancel' },
      { action: 'queue', subaction: 'submit', class: 'p9', command: 'echo hi' },
      { action: 'queue', subaction: 'submit', class: 'p1' },
      { action: 'queue', subaction: 'submit', command: 'echo hi', max_compute_seconds: 0 },
      { action: 'queue', subaction: 'submit', command: 'echo hi', target: '../bad' },
      { action: 'queue', subaction: 'submit', command: 'echo hi' },
      { action: 'queue', subaction: 'submit', command: 'echo hi', memory_gb: 1.5 },
      { action: 'queue', subaction: 'submit', command: 'echo hi', kind: 'hanzod.run' },
    ]) {
      const res = await researchTool.handler(args);
      expect(res.isError).toBe(true);
      expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });
});

describe('research queue views (summary, newest first, online workers)', () => {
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

  test('ls is newest first, filtered, limited, and carries no command', async () => {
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
    const res = await researchTool.handler({ action: 'queue', subaction: 'ls' });
    const data = parseEnvelope(res).data;
    expect(data.jobs.map((j: any) => j.id)).toEqual(['b-new', 'd-gpu', 'c-mid', 'a-old']);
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
      const r = await researchTool.handler({ action: 'queue', subaction: 'ls', ...extra });
      return parseEnvelope(r).data.jobs.map((j: any) => j.id);
    };
    expect(await filtered({ limit: 2 })).toEqual(['b-new', 'd-gpu']);
    expect(await filtered({ status: 'completed' })).toEqual(['d-gpu', 'c-mid']);
    expect(await filtered({ target: 'host-b' })).toEqual(['d-gpu']);
    expect(await filtered({ queue: 'queue:any.p3' })).toEqual(['c-mid']);
    expect(await filtered({ since: '2h' })).toEqual(['b-new', 'd-gpu']);
    expect(await filtered({ study_id: 'nope' })).toEqual([]);
    expect(await filtered({ since: '2020-01-01' })).toHaveLength(4);
    expect(await filtered({ since: '2999-01-01T00:00:00Z' })).toEqual([]);

    // Only a span, a date or an RFC 3339 time: a bare number is not the year 2001.
    for (const since of ['7', '2001', 'soon', '2026-02-30', '12/01/2026', '2026-12-01 10:00']) {
      const r = await researchTool.handler({ action: 'queue', subaction: 'ls', since });
      expect(parseEnvelope(r).error.code).toBe('INVALID_ARGS');
      expect(parseEnvelope(r).error.message).toContain('since takes a span like 30m, 2h, 7d');
    }

    const bad = await researchTool.handler({ action: 'queue', subaction: 'ls', since: 'soon' });
    expect(parseEnvelope(bad).error.code).toBe('INVALID_ARGS');
    const zero = await researchTool.handler({ action: 'queue', subaction: 'ls', limit: 0 });
    expect(parseEnvelope(zero).error.code).toBe('INVALID_ARGS');
  });

  test('get is a summary; full adds the command once; an unoffered job says how long it waited', async () => {
    const rec = job('job-1', 'SCHEDULED', 'queue:host-a.p4', 720, { result: { command: 'SECRET-COMMAND --flag', exit_code: 3 } });
    nextResponses = [{ body: rec }];
    const brief = await researchTool.handler({ action: 'queue', subaction: 'get', id: 'job-1' });
    const data = parseEnvelope(brief).data;
    expect(text(brief)).not.toContain('SECRET-COMMAND');
    expect(data).toMatchObject({ id: 'job-1', status: 'SCHEDULED', queue: 'queue:host-a.p4', exitCode: 3 });
    expect(data.waiting).toMatch(/^not yet offered to a worker \(age 1[12]m\)$/);

    nextResponses = [{ body: { ...rec, lastBusyReason: 'local_gpu_lock_held', deferCount: 2, notBefore: ago(-60) } }];
    const busy = parseEnvelope(await researchTool.handler({ action: 'queue', subaction: 'get', id: 'job-1' })).data;
    expect(busy).toMatchObject({ lastBusyReason: 'local_gpu_lock_held', deferCount: 2 });
    expect(busy.waiting).toBeUndefined();

    nextResponses = [{ body: { ...rec, attempt: 2, failureCause: 'worker lost' } }];
    const retry = parseEnvelope(await researchTool.handler({ action: 'queue', subaction: 'get', id: 'job-1' })).data;
    expect(retry.waiting).toBeUndefined();

    // full is the complete raw activity: input.* and result.* both present.
    nextResponses = [{ body: rec }];
    const full = parseEnvelope(await researchTool.handler({ action: 'queue', subaction: 'get', id: 'job-1', full: true })).data;
    expect(full.input).toEqual({ command: 'SECRET-COMMAND --flag', study_id: 'st-1' });
    expect(full.result).toEqual({ command: 'SECRET-COMMAND --flag', exit_code: 3 });
    expect(full.execution.runId).toBe('job-1');
  });

  test('cursor or page_size returns the server page untouched, for ls', async () => {
    const page = { activities: [job('a', 'COMPLETED', 'queue:host-a.p3', 60)], nextCursor: 'n2' };
    nextResponses = [{ body: page }];
    const ls = parseEnvelope(await researchTool.handler({ action: 'queue', subaction: 'ls', page_size: 5 }));
    expect(ls.data).toEqual(page);
    expect(recorded).toHaveLength(1);
    expect(recorded[0].query.get('pageSize')).toBe('5');

    nextResponses = [{ body: page }];
    await researchTool.handler({ action: 'queue', subaction: 'ls', cursor: 'c1' });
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
    const data = parseEnvelope(await researchTool.handler({ action: 'queue', subaction: 'ls' })).data;
    expect(data.truncated).toBe(true);
    expect(data.fetched).toBe(50);
    expect(recorded.length - prev).toBe(50);
  });

  test('get falls back to the run id when the activity id 404s', async () => {
    const rec = job('job-1', 'STARTED', 'queue:host-a.p3', 60);
    rec.execution.runId = 'run-9';
    nextResponses = [{ status: 404, body: { error: 'not found' } }, { body: { activities: [rec] } }, { body: rec }];
    const res = await researchTool.handler({ action: 'queue', subaction: 'get', id: 'job-1' });
    expect(res.isError).toBeFalsy();
    expect(recorded.map((r) => r.pathname)).toEqual([
      '/v1/workflow/namespaces/gpu-jobs/activities/job-1/job-1',
      '/v1/workflow/namespaces/gpu-jobs/activities',
      '/v1/workflow/namespaces/gpu-jobs/activities/job-1/run-9',
    ]);
  });
});

describe('research queue submit artifact_paths', () => {
  test('passes a checked list through and refuses the rest without a network call', async () => {
    const submit = (extra: Record<string, unknown>) =>
      researchTool.handler({ action: 'queue', subaction: 'submit', command: 'echo hi', memory_gb: 1, ...extra });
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

describe('research queue submit activity type', () => {
  test('defaults to hanzod.run and keeps an explicit kind without requiring memory_gb', async () => {
    process.env.HANZO_API_KEY = 'sk-ts-research';
    recorded.length = 0;
    expect((await researchTool.handler({ action: 'queue', subaction: 'submit', command: 'echo hi', memory_gb: 4 })).isError).toBeFalsy();
    expect((await researchTool.handler({ action: 'queue', subaction: 'submit', command: 'echo hi', kind: 'echo' })).isError).toBeFalsy();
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

    const res = await researchTool.handler({ action: 'queue', subaction: 'ls' });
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
      { body: { id: 'disp-102', status: 'cancelled' } },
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

    const cancelledSub = await researchTool.handler({
      action: 'dispatch',
      subaction: 'cancel',
      id: 'disp-102',
    });
    expect(cancelledSub.isError).toBeFalsy();

    expect(recorded).toHaveLength(3);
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

    expect(recorded[2].method).toBe('POST');
    expect(recorded[2].pathname).toBe('/v1/research/dispatch/disp-102/cancel');
    expect(JSON.parse(recorded[2].body)).toEqual({});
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

describe('research CLI parity (status fallback, limit slicing, singular/plural aliases)', () => {
  test('status falls back from run to study (with runs_summary) to job', async () => {
    nextResponses = [
      // Study ID: runs empty -> studies hit -> runs?study=
      { body: { total: 0, data: null } },
      { body: { total: 1, data: [{ id: 'study-1', title: 'Parity' }] } },
      { body: { total: 2, data: [{ id: 'r1', completion: 'complete' }, { id: 'r2', completion: 'partial' }] } },
      // Job ID: runs empty -> studies empty -> workflow activities hit
      { body: { total: 0, data: [] } },
      { body: { total: 0, data: null } },
      { body: { execution: { workflowId: 'gpu-9', runId: 'gpu-9' }, status: 'ACTIVITY_TASK_STATE_STARTED' } },
    ];

    const studyRes = await researchTool.handler({ action: 'status', id: 'study-1' });
    expect(studyRes.isError).toBeFalsy();
    const studyData = parseEnvelope(studyRes).data;
    expect(studyData.kind).toBe('study');
    expect(studyData.data[0].id).toBe('study-1');
    expect(studyData.runs_summary.total).toBe(2);

    const jobRes = await researchTool.handler({ action: 'status', id: 'gpu-9' });
    expect(jobRes.isError).toBeFalsy();
    const jobData = parseEnvelope(jobRes).data;
    expect(jobData.kind).toBe('job');
    expect(jobData.id).toBe('gpu-9');
    expect(jobData.status).toBe('STARTED');

    expect(recorded.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'GET /v1/research/runs',
      'GET /v1/research/studies',
      'GET /v1/research/runs',
      'GET /v1/research/runs',
      'GET /v1/research/studies',
      'GET /v1/workflow/namespaces/gpu-jobs/activities/gpu-9/gpu-9',
    ]);
  });

  test('limit is forwarded and sliced on studies, runs, ledger, jobs and singular aliases work', async () => {
    const five = (p: string) => ({ total: 5, data: [1, 2, 3, 4, 5].map((i) => ({ id: `${p}-${i}` })) });
    nextResponses = [
      { body: five('st') },
      { body: five('run') },
      { body: five('ev') },
      { body: { workers: [{ id: 'van' }] } },
      {
        body: {
          activities: [1, 2, 3, 4].map((i) => ({
            execution: { workflowId: `j-${i}`, runId: `j-${i}` },
            status: 'ACTIVITY_TASK_STATE_COMPLETED',
            startTime: `2026-12-20T0${i}:00:00Z`,
          })),
        },
      },
    ];

    const st = parseEnvelope(await researchTool.handler({ action: 'study', limit: 2 }));
    expect(st.meta.action).toBe('studies');
    expect(st.data.data).toHaveLength(2);

    const rn = parseEnvelope(await researchTool.handler({ action: 'run', limit: 2 }));
    expect(rn.meta.action).toBe('runs');
    expect(rn.data.data).toHaveLength(2);

    const lg = parseEnvelope(await researchTool.handler({ action: 'ledger', limit: 2 }));
    expect(lg.meta.action).toBe('ledger');
    expect(lg.data.data).toHaveLength(2);

    const mc = parseEnvelope(await researchTool.handler({ action: 'machine' }));
    expect(mc.meta.action).toBe('machines');

    const jb = parseEnvelope(await researchTool.handler({ action: 'job', limit: 2 }));
    expect(jb.meta.action).toBe('jobs');
    expect(jb.data.jobs).toHaveLength(2);

    expect(recorded[0].query.get('limit')).toBe('2');
    expect(recorded[1].query.get('limit')).toBe('2');
    expect(recorded[2].query.get('limit')).toBe('2');
    expect(recorded[3].pathname).toBe('/v1/compute/fleet/workers');
    expect(recorded[4].query.get('limit')).toBe('2');
  });
});
