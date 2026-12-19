/**
 * Unit tests for canonical `research` tool (#17):
 *   - Model Zoo `candidates` (list, frontier, create, qualify, retract + project/family filters)
 *   - Paired run `compare` (baseline/candidate & run_a/run_b)
 *   - Unified fleet GPU `queue` (ls, fleet, get with runId resolution, submit P1-P4, cancel, schedules/schedule)
 *   - Invalid subaction/argument validation, auth & org header propagation, and 19-tool canonical surface
 */

import { describe, test, expect, beforeAll, afterAll, beforeEach, afterEach } from '@jest/globals';
import * as http from 'http';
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
  prevOrg = process.env.HANZO_ORG;

  delete process.env.RESEARCH_BASE;
  process.env.HANZO_API_BASE = `http://127.0.0.1:${addr.port}`;
  process.env.HANZO_API_KEY = 'sk-ts-research';
  delete process.env.HANZO_ORG;
});

afterAll(async () => {
  if (prevApiBase === undefined) delete process.env.HANZO_API_BASE; else process.env.HANZO_API_BASE = prevApiBase;
  if (prevResearchBase === undefined) delete process.env.RESEARCH_BASE; else process.env.RESEARCH_BASE = prevResearchBase;
  if (prevKey === undefined) delete process.env.HANZO_API_KEY; else process.env.HANZO_API_KEY = prevKey;
  if (prevOrg === undefined) delete process.env.HANZO_ORG; else process.env.HANZO_ORG = prevOrg;
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

beforeEach(() => {
  recorded.length = 0;
  nextResponses = [];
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
    expect(researchTool.inputSchema.properties.action.enum).toEqual(
      expect.arrayContaining(['candidates', 'compare', 'queue']),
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
  test('supports ls (default), fleet, get (resolving runId), submit (P1-P4), cancel, and schedules/schedule', async () => {
    nextResponses = [
      // 1. default ls
      { body: { activities: [{ activityId: 'job-1', runId: 'run-real-1' }] } },
      // 2. fleet
      { body: { activities: [{ activityId: 'spark', status: 'RUNNING' }] } },
      // 3. get -> list to resolve runId
      { body: { activities: [{ activityId: 'job-1', runId: 'run-real-1' }] } },
      // 4. get -> fetch by resolved runId
      { body: { activityId: 'job-1', runId: 'run-real-1', status: 'RUNNING' } },
      // 5. submit targeted P1
      { body: { activityId: 'job-p1', taskQueue: 'queue:spark.p1' } },
      // 6. submit any-GPU P4
      { body: { activityId: 'job-p4', taskQueue: 'queue:any.p4' } },
      // 7. cancel -> list to resolve runId
      { body: { activities: [{ activityId: 'job-1', runId: 'run-real-1' }] } },
      // 8. cancel -> POST cancel
      { body: { activityId: 'job-1', runId: 'run-real-1', status: 'CANCELED' } },
      // 9. schedules list
      { body: { schedules: [{ id: 'nightly-eval' }] } },
      // 10. schedule create
      { body: { id: 'hourly-bench', cron: '0 * * * *' } },
    ];

    expect((await researchTool.handler({ action: 'queue' })).isError).toBeFalsy();
    expect((await researchTool.handler({ action: 'queue', subaction: 'fleet' })).isError).toBeFalsy();

    const got = await researchTool.handler({ action: 'queue', subaction: 'get', id: 'job-1' });
    expect(got.isError).toBeFalsy();
    expect(parseEnvelope(got).data.runId).toBe('run-real-1');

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
      'GET /v1/workflow/namespaces/fleet/activities',
      'GET /v1/workflow/namespaces/gpu-jobs/activities',
      'GET /v1/workflow/namespaces/gpu-jobs/activities/job-1/run-real-1',
      'POST /v1/workflow/namespaces/gpu-jobs/activities',
      'POST /v1/workflow/namespaces/gpu-jobs/activities',
      'GET /v1/workflow/namespaces/gpu-jobs/activities',
      'POST /v1/workflow/namespaces/gpu-jobs/activities/job-1/run-real-1/cancel',
      'GET /v1/workflow/namespaces/gpu-jobs/schedules',
      'POST /v1/workflow/namespaces/gpu-jobs/schedules',
    ]);

    const submitPayload = JSON.parse(recorded[4].body);
    expect(recorded[4].headers['idempotency-key']).toBe('idem-p1');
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

    const anyPayload = JSON.parse(recorded[5].body);
    expect(anyPayload.taskQueue).toBe('queue:any.p4');
    expect(anyPayload.input.command).toBe('python sweep.py');

    expect(JSON.parse(recorded[7].body)).toEqual({ reason: 'superseded' });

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
});
