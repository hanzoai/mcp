/**
 * research — Unified Hanzo Science & Research tool (HIP-0300 / HIP-1334 / HIP-1403).
 *
 * Mirrors rust/src/tools/cloud_web.rs::ResearchTool + existing /v1/research/* science plane:
 *   studies        GET  /v1/research/studies
 *   runs           GET  /v1/research/runs
 *   start          POST /v1/research/{runs|studies|experiments}
 *   status         GET  /v1/research/runs?id=...
 *   ledger         GET/POST /v1/research/evidence
 *   artifacts      GET/POST /v1/research/artifacts
 *   search         POST /v1/ask (mode="research", Accept: text/event-stream)
 *   candidates     GET/POST /v1/research/candidates (list, frontier, create/propose, qualify, retract)
 *   compare        GET  /v1/research/compare (baseline/run_a vs candidate/run_b)
 *   queue          Fleet GPU queue & workers (/v1/fleet/workers + gpu-jobs activities/schedules)
 *   lineage        GET  /v1/research/evidence/:id/dependents | /v1/research/experiments[/:id]/versions
 *   evaluations    GET/POST /v1/research/evaluations | GET /v1/research/compare
 *   replicate      POST /v1/research/claims/:id/replicate | GET/POST /v1/research/claims
 *   evidence       GET/POST /v1/research/evidence[/:id]
 *   release_status GET  /v1/research/{decisions|commitments|standard}
 */

import { Tool, ToolResult } from '../types/index.js';
import { applyHanzoOrgHeader, hanzoFetch, requireHanzoToken, SignedOut } from './hanzo-auth.js';
import {
  artifactPaths,
  entries,
  nextCursor,
  parseSince,
  resolveRun,
  select,
  summary,
} from './research-queue.js';

const GPU_ACTIVITIES_PATH = '/v1/workflow/namespaces/gpu-jobs/activities';
const FLEET_WORKERS_PATH = '/v1/compute/fleet/workers';
const GPU_SCHEDULES_PATH = '/v1/workflow/namespaces/gpu-jobs/schedules';
const RESEARCH_DISPATCH_PATH = '/v1/research/dispatch';
const VALID_GPU_CLASSES = new Set(['p1', 'p2', 'p3', 'p4']);
const VALID_DISPATCH_KINDS = new Set(['build', 'test', 'train', 'bench']);
const SAFE_DISPATCH_ID_RE = /^[A-Za-z0-9._:-]+$/;
let gpuJobSeq = 1;

export const SCIENCE_RESEARCH_ACTIONS = [
  'candidates',
  'lineage',
  'evaluations',
  'replicate',
  'evidence',
  'release_status',
] as const;

export const RESEARCH_ACTIONS = [
  'studies',
  'runs',
  'machines',
  'jobs',
  'start',
  'status',
  'ledger',
  'artifacts',
  'search',
  'compare',
  'queue',
  'dispatch',
  'cancel',
  ...SCIENCE_RESEARCH_ACTIONS,
] as const;

const ACTIONS = RESEARCH_ACTIONS;

function apiBase(): string {
  const raw =
    process.env.RESEARCH_BASE ||
    process.env.HANZO_API_BASE ||
    process.env.HANZO_API_URL ||
    process.env.HANZO_CLOUD_API ||
    process.env.API_URL ||
    'https://api.hanzo.ai';
  return raw.trim().replace(/\/+$/, '').replace(/\/v1$/, '');
}

function qs(params: Record<string, string | undefined>): string {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== '') p.set(k, v);
  }
  const s = p.toString();
  return s ? `?${s}` : '';
}

function decodeFrames(body: string): any[] {
  const out: any[] = [];
  let data = '';
  const flush = () => {
    const payload = data.trim();
    data = '';
    if (!payload || payload === '[DONE]') return;
    try {
      out.push(JSON.parse(payload));
    } catch {}
  };
  for (const line of body.split(/\r?\n/)) {
    if (!line.trim()) {
      flush();
      continue;
    }
    if (line.startsWith('data:')) {
      const rest = line.slice(5);
      if (data) data += '\n';
      data += rest.startsWith(' ') ? rest.slice(1) : rest;
    }
  }
  flush();
  return out;
}

function foldStream(events: any[]): Record<string, unknown> {
  const errEvt = events.find((e) => e?.type === 'error');
  if (errEvt) throw new Error(String(errEvt.error || 'answer failed'));

  let answer = '';
  let sources: Array<Record<string, string>> = [];
  let followUps: unknown[] = [];
  let done = false;

  const mapSource = (s: any) => ({
    url: typeof s?.url === 'string' ? s.url : '',
    title: typeof s?.title === 'string' ? s.title : '',
    favicon: typeof s?.favicon === 'string' ? s.favicon : '',
  });

  for (const e of events) {
    switch (e?.type) {
      case 'text':
        answer += typeof e.delta === 'string' ? e.delta : '';
        break;
      case 'sources':
        if (Array.isArray(e.sources)) sources = e.sources.map(mapSource);
        break;
      case 'follow_ups':
        if (Array.isArray(e.questions)) followUps = e.questions;
        break;
      case 'done':
        done = true;
        if (typeof e.answer === 'string' && e.answer) answer = e.answer;
        if (Array.isArray(e.sources) && e.sources.length) sources = e.sources.map(mapSource);
        break;
    }
  }
  if (!answer) throw new Error('stream ended without an answer');
  return {
    mode: 'research',
    answer,
    sources,
    follow_ups: followUps,
    complete: done,
  };
}

function envelope(data: unknown, action: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: true, data, error: null, meta: { tool: 'research', action } }, null, 2) }],
  };
}

function fail(action: string, code: string, message: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: false, data: null, error: { code, message }, meta: { tool: 'research', action } }, null, 2) }],
    isError: true,
  };
}

function nonEmpty(v: unknown): string | undefined {
  if (typeof v !== 'string') return undefined;
  const s = v.trim();
  return s ? s : undefined;
}

function nextGpuJobId(): string {
  return `gpu-${Date.now()}-${gpuJobSeq++}`;
}

function validateQueueClass(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const normalized = (nonEmpty(raw) ?? 'p2').toLowerCase();
  if (VALID_GPU_CLASSES.has(normalized)) {
    return { ok: true, value: normalized };
  }
  return { ok: false, error: `class must be one of: p1, p2, p3, p4 (got "${normalized}")` };
}

function validateQueueTarget(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const target = nonEmpty(raw) ?? 'any';
  if (/^[A-Za-z0-9._-]+$/.test(target)) {
    return { ok: true, value: target };
  }
  return { ok: false, error: `invalid target "${target}": expected node name or "any"` };
}

const MAX_LIST_PAGES = 50;
const LIST_PAGE_SIZE = '200';

/**
 * Every record of a namespace, following `nextCursor` until it repeats or ends, and
 * whether the page cap cut the listing short with a cursor still pending.
 */
async function listAll(
  path: string,
  key: string,
  extraParams: Record<string, string | undefined> = {},
): Promise<{ rows: any[]; truncated: boolean }> {
  const rows: any[] = [];
  const seen = new Set<string>();
  let cursor: string | undefined;
  let pending = false;
  for (let i = 0; i < MAX_LIST_PAGES; i++) {
    const page = await jsonReq(`${path}${qs({ pageSize: LIST_PAGE_SIZE, ...extraParams, cursor })}`, key);
    rows.push(...entries(page));
    const next = nextCursor(page);
    if (!next || seen.has(next)) {
      pending = false;
      break;
    }
    seen.add(next);
    cursor = next;
    pending = true;
  }
  return { rows, truncated: pending };
}

function validateNamespace(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const ns = nonEmpty(raw) ?? 'gpu-jobs';
  if (/^[A-Za-z0-9._-]+$/.test(ns) && !/^\.+$/.test(ns)) {
    return { ok: true, value: ns };
  }
  return { ok: false, error: `invalid namespace "${ns}"` };
}

function activitiesPath(ns: string): string {
  return `/v1/workflow/namespaces/${encodeURIComponent(ns)}/activities`;
}

function validateLimit(raw: unknown): { ok: true; value?: number } | { ok: false; error: string } {
  if (raw === undefined || raw === null) return { ok: true };
  const n = Number(raw);
  if (!Number.isInteger(n) || n <= 0) {
    return { ok: false, error: 'limit must be a positive whole number' };
  }
  return { ok: true, value: n };
}

function applyLimit<T>(body: T, limit?: number): T {
  if (!limit || body === null || body === undefined) return body;
  if (Array.isArray(body)) return body.slice(0, limit) as unknown as T;
  if (typeof body === 'object') {
    const obj = body as Record<string, unknown>;
    for (const key of ['data', 'studies', 'runs', 'evidence', 'activities', 'jobs', 'items', 'workers', 'machines']) {
      if (Array.isArray(obj[key])) {
        return { ...obj, [key]: (obj[key] as unknown[]).slice(0, limit) } as T;
      }
    }
  }
  return body;
}

function hasRows(body: unknown): boolean {
  if (Array.isArray(body)) return body.length > 0;
  if (body && typeof body === 'object') {
    const obj = body as Record<string, unknown>;
    for (const key of ['data', 'runs', 'studies', 'activities', 'jobs']) {
      if (key in obj) {
        const val = obj[key];
        if (Array.isArray(val)) return val.length > 0;
        if (val && typeof val === 'object') return Object.keys(val).length > 0;
        return val !== null && val !== undefined;
      }
    }
    if (typeof obj.total === 'number') return obj.total > 0;
    return typeof obj.id === 'string' && obj.id.length > 0;
  }
  return false;
}

function summarizeStudyRuns(runsBody: unknown, cap: number): Record<string, unknown> {
  const obj = runsBody && typeof runsBody === 'object' ? (runsBody as Record<string, any>) : null;
  const rows: any[] = Array.isArray(obj?.data)
    ? obj.data
    : Array.isArray(obj?.runs)
      ? obj.runs
      : Array.isArray(runsBody)
        ? runsBody
        : [];
  const total = typeof obj?.total === 'number' ? obj.total : rows.length;
  const byCompletion: Record<string, number> = {};
  for (const r of rows) {
    const key =
      (typeof r?.completion === 'string' && r.completion) ||
      (typeof r?.status === 'string' && r.status) ||
      'unknown';
    byCompletion[key] = (byCompletion[key] ?? 0) + 1;
  }
  const sample = rows.slice(0, cap).map((r) => {
    const item: Record<string, unknown> = {};
    for (const k of ['id', 'benchmark', 'system', 'completion', 'status', 'ended']) {
      if (r?.[k] !== undefined && r?.[k] !== null) item[k] = r[k];
    }
    return item;
  });
  return { total, by_completion: byCompletion, sample };
}

/** The server's own page query when the caller named a `cursor` or `page_size`. */
function rawPage(args: any): string | undefined {
  const size = args.page_size ?? args.pageSize;
  const q = qs({
    cursor: nonEmpty(args.cursor),
    pageSize: size !== undefined && size !== null ? String(size) : undefined,
  });
  return q === '' ? undefined : q;
}

/**
 * Call `{activities}/{id}/{runId}{tail}`. The run id is the caller's, else the
 * activity id; on a 404 the job is looked up by either id and the call retried.
 */
async function onJob(
  id: string,
  explicitRunId: string | undefined,
  tail: string,
  key: string,
  method = 'GET',
  body?: unknown,
  idempotencyKey?: string,
  basePath = GPU_ACTIVITIES_PATH,
): Promise<unknown> {
  const at = (wf: string, run: string) =>
    `${basePath}/${encodeURIComponent(wf)}/${encodeURIComponent(run)}${tail}`;
  const run = explicitRunId ?? id;
  try {
    return await jsonReq(at(id, run), key, method, body, idempotencyKey);
  } catch (e) {
    if (explicitRunId || !String((e as Error)?.message).startsWith('404')) throw e;
    const { rows, truncated } = await listAll(basePath, key);
    const hit = resolveRun(rows, id);
    if (!hit) {
      throw new Error(
        truncated
          ? `job ${id} not found in the first ${rows.length} records; the listing is truncated, so it may exist`
          : `job ${id} not found`,
      );
    }
    if (hit.workflowId === id && hit.runId === id) throw e;
    return jsonReq(at(hit.workflowId, hit.runId), key, method, body, idempotencyKey);
  }
}

function validateDispatchKind(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const normalized = (nonEmpty(raw) ?? '').toLowerCase();
  if (!normalized) {
    return { ok: false, error: 'kind required for dispatch: one of build, test, train, bench' };
  }
  if (VALID_DISPATCH_KINDS.has(normalized)) {
    return { ok: true, value: normalized };
  }
  return { ok: false, error: `kind must be one of: build, test, train, bench (got "${normalized}")` };
}

function validateDispatchId(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const id = nonEmpty(raw);
  if (!id) {
    return { ok: false, error: 'id required for dispatch cancel' };
  }
  if (!SAFE_DISPATCH_ID_RE.test(id) || /^\.+$/.test(id)) {
    return { ok: false, error: `invalid dispatch id "${id}"` };
  }
  return { ok: true, value: id };
}

function validatePositiveInt(
  name: string,
  raw: unknown,
): { ok: true; value?: number } | { ok: false; error: string } {
  if (raw === undefined || raw === null) return { ok: true };
  if (typeof raw !== 'number' || !Number.isInteger(raw) || raw <= 0) {
    return { ok: false, error: `${name} must be a positive integer (> 0)` };
  }
  return { ok: true, value: raw };
}

class RunCredentialError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'RunCredentialError';
  }
}

async function jsonReq(
  path: string,
  key: string,
  method = 'GET',
  body?: unknown,
  idempotencyKey?: string,
): Promise<unknown> {
  let bearer = key;
  if (process.env.HANZO_API_KEY_FILE !== undefined) {
    const fresh = requireHanzoToken();
    if (!fresh.ok) throw new RunCredentialError(fresh.error);
    bearer = fresh.token;
  }
  const headers: Record<string, string> = applyHanzoOrgHeader({
    'Content-Type': 'application/json',
    Accept: 'application/json',
    Authorization: `Bearer ${bearer}`,
  });
  if (idempotencyKey && method !== 'GET') {
    headers['Idempotency-Key'] = idempotencyKey;
  }
  const r = await hanzoFetch(`${apiBase()}${path}`, {
    method,
    headers,
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const txt = await r.text();
  if (!r.ok) throw new Error(`${r.status}: ${txt.slice(0, 300)}`);
  return txt ? JSON.parse(txt) : null;
}

export const researchTool: Tool = {
  name: 'research',
  description:
    'Hanzo Science & Research tool (/v1/science + /v1/research evidence, managed dispatch & Model Zoo plane + /v1/fleet GPU queue & reservations + /v1/ask deep cited synthesis): ' +
    'studies, runs, start, status, ledger, artifacts, search, candidates, compare, queue, dispatch, cancel, lineage, evaluations, replicate, evidence, release_status.',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...ACTIONS],
        default: 'search',
        description:
          'Research action: studies (alias: study) | runs (alias: run) | machines (alias: machine) | jobs (alias: job) | start | status | ledger | artifacts | search | compare | queue | dispatch | cancel | candidates | lineage | evaluations | replicate | evidence | release_status',
      },
      subaction: {
        type: 'string',
        description:
          'Sub-action for candidates (list, frontier, create, qualify, retract) or queue (ls, fleet, get, submit, cancel, schedules, schedule)',
      },
      query: { type: 'string', description: 'Question to research (action=search; alias: q)' },
      mode: {
        type: 'string',
        enum: ['research', 'deep'],
        default: 'research',
        description: 'Answer mode for action=search (research or retired deep)',
      },
      id: { type: 'string', description: 'Study, experiment, run, candidate, claim, evidence, or GPU job activity ID' },
      run_id: { type: 'string', description: 'Optional workflow runId override (status, artifacts, queue get/cancel/submit)' },
      op: {
        type: 'string',
        enum: ['list', 'frontier', 'create', 'propose', 'qualify', 'retract', 'compare'],
        description: 'Legacy alias for subaction (e.g. candidates qualify/retract/propose, evaluations compare)',
      },
      family: { type: 'string', description: 'Model Zoo family filter (action=candidates)' },
      frontier: { type: 'boolean', description: 'Return frontier candidates (action=candidates)' },
      baseline: { type: 'string', description: 'Baseline run ID for paired delta comparison (action=compare; alias: run_a)' },
      candidate: { type: 'string', description: 'Candidate run ID for paired delta comparison (action=compare; alias: run_b)' },
      run_a: { type: 'string', description: 'First run ID for comparison (action=compare/evaluations)' },
      run_b: { type: 'string', description: 'Second run ID for comparison (action=compare/evaluations)' },
      benchmark: { type: 'string', description: 'Benchmark ID (filter runs/ledger/candidates/evaluations or tag queue submit)' },
      system: { type: 'string', description: 'Filter runs/candidates by system under test' },
      completion: { type: 'string', enum: ['complete', 'partial', 'inconsistent', 'unknown'] },
      project: { type: 'string', description: 'Project sub-scope' },
      sha256: { type: 'string', description: 'Content-addressed artifact SHA-256 (artifacts)' },
      content_b64: { type: 'string', description: 'Base64-encoded artifact bytes to upload (artifacts)' },
      kind: {
        type: 'string',
        description: 'Target kind for start/artifacts/lineage/release_status/queue submit/dispatch (study, experiment, run, snapshot, report, evidence, decisions, commitments, standard; queue submit activity type, default hanzod.run; or build, test, train, bench for action=dispatch)',
      },
      idempotency_key: { type: 'string', description: 'Idempotency key header (and body field for action=dispatch) for mutating Research API requests' },
      repo: { type: 'string', description: 'Repository slug or path for managed science dispatch (action=dispatch)' },
      ref: { type: 'string', description: 'Git ref (branch, tag, or commit SHA) for managed science dispatch (action=dispatch)' },
      experiment_id: { type: 'string', description: 'Optional experiment ID linked to a managed science dispatch job (action=dispatch)' },
      budget_micro_usd: { type: 'integer', minimum: 1, description: 'Micro-USD spending cap enforced server-side for managed science dispatch (action=dispatch, e.g. 500000 for $0.50)' },
      timeout_seconds: { type: 'integer', minimum: 1, description: 'Maximum execution duration in seconds for managed science dispatch (action=dispatch)' },
      target: { type: 'string', description: 'Target GPU node name or "any" (subaction=submit -> queue:<target>.<class>; subaction=ls filters by host)' },
      class: {
        type: 'string',
        enum: ['p1', 'p2', 'p3', 'p4'],
        default: 'p2',
        description: 'GPU queue priority class (action=queue, subaction=submit)',
      },
      command: { type: 'string', description: 'Command to execute on the GPU worker (action=queue, subaction=submit)' },
      required_backend: { type: 'string', description: 'Required compute backend (e.g. cuda, rocm, metal, mlx) for queue submit' },
      memory_gb: { type: 'number', description: 'Minimum memory requirement in GB (action=queue, subaction=submit)' },
      disk_gb: { type: 'number', description: 'Minimum disk space requirement in GB (action=queue, subaction=submit)' },
      max_compute_seconds: { type: 'integer', description: 'Maximum compute duration in seconds (action=queue, subaction=submit)' },
      candidate_id: { type: 'string', description: 'Optional Model Zoo candidate specimen ID linked to a GPU job' },
      study_id: { type: 'string', description: 'Study ID linked to a GPU job (subaction=submit) or to filter by (subaction=ls)' },
      sync_cloud: { type: 'boolean', description: 'Whether the GPU job should sync outputs/evidence to Hanzo Cloud' },
      reason: { type: 'string', description: 'Cancellation reason (action=queue, subaction=cancel)' },
      artifact_paths: {
        type: 'array',
        items: { type: 'string' },
        maxItems: 16,
        description: 'Workspace-relative files the job leaves, uploaded as artifacts of the run: at most 16, no leading /, no .. (action=queue, subaction=submit)',
      },
      status: { type: 'string', description: 'Only this state: scheduled | started | completed | failed | canceled (action=queue, subaction=ls)' },
      queue: { type: 'string', description: 'Only this queue, e.g. queue:host-a.p3 (action=queue, subaction=ls)' },
      namespace: { type: 'string', description: 'Workflow namespace for GPU job activities (default: gpu-jobs)' },
      since: { type: 'string', description: 'Only jobs started within this long (30m, 2h, 7d) or after this date (action=queue, subaction=ls)' },
      limit: { type: 'integer', minimum: 1, description: 'Maximum number of records to return (studies, runs, jobs, ledger, machines, and queue ls; forwarded as query param and sliced client-side)' },
      full: { type: 'boolean', description: 'Return the complete raw activity, input and result included, instead of the summary (action=queue, subaction=get)' },
      cursor: { type: 'string', description: "Return the server's raw page {activities,nextCursor} from this cursor (action=queue, subaction=ls)" },
      page_size: { type: 'integer', description: "Return the server's raw page of this size {activities,nextCursor}; without cursor or page_size ls returns the compact view (action=queue, subaction=ls)" },
      body: { type: 'object', description: 'Payload for write actions (start, ledger, candidates, evaluations, replicate, evidence, queue)' },
    },
  },
  handler: async (args: any = {}): Promise<ToolResult> => {
    const action = String(args.action || 'search').trim().toLowerCase();
    const auth = requireHanzoToken();
    if (!auth.ok) {
      return fail(action, 'NO_API_KEY', auth.error);
    }
    const key = auth.token;

    const idempotencyKey = typeof args.idempotency_key === 'string' && args.idempotency_key.trim()
      ? args.idempotency_key.trim()
      : undefined;

    const qstr = qs({
      id: args.id,
      benchmark: args.benchmark,
      system: args.system,
      completion: args.completion,
      project: args.project,
    });

    try {
      switch (action) {
        case 'studies':
        case 'study': {
          const lim = validateLimit(args.limit);
          if (!lim.ok) return fail('studies', 'INVALID_ARGS', lim.error);
          const q = qs({
            id: args.id,
            benchmark: args.benchmark,
            system: args.system,
            completion: args.completion,
            project: args.project,
            limit: lim.value !== undefined ? String(lim.value) : undefined,
          });
          return envelope(applyLimit(await jsonReq(`/v1/research/studies${q}`, key), lim.value), 'studies');
        }

        case 'runs':
        case 'run': {
          const lim = validateLimit(args.limit);
          if (!lim.ok) return fail('runs', 'INVALID_ARGS', lim.error);
          const q = qs({
            id: args.id,
            benchmark: args.benchmark,
            system: args.system,
            study: args.study ?? args.study_id,
            completion: args.completion,
            project: args.project,
            limit: lim.value !== undefined ? String(lim.value) : undefined,
          });
          return envelope(applyLimit(await jsonReq(`/v1/research/runs${q}`, key), lim.value), 'runs');
        }

        case 'machines':
        case 'machine': {
          const lim = validateLimit(args.limit);
          if (!lim.ok) return fail('machines', 'INVALID_ARGS', lim.error);
          const q = qs({ limit: lim.value !== undefined ? String(lim.value) : undefined });
          return envelope(applyLimit(await jsonReq(`${FLEET_WORKERS_PATH}${q}`, key), lim.value), 'machines');
        }

        case 'jobs':
        case 'job': {
          const nsCheck = validateNamespace(args.namespace);
          if (!nsCheck.ok) return fail('jobs', 'INVALID_ARGS', nsCheck.error);
          const actPath = activitiesPath(nsCheck.value);
          const targetId = nonEmpty(args.id);
          if (!nonEmpty(args.subaction) && !nonEmpty(args.op) && targetId) {
            const act = await onJob(targetId, nonEmpty(args.run_id) ?? nonEmpty(args.runId), '', key, 'GET', undefined, undefined, actPath);
            return envelope(args.full === true ? act : summary(act as any, Date.now(), false), 'jobs');
          }
          const lim = validateLimit(args.limit);
          if (!lim.ok) return fail('jobs', 'INVALID_ARGS', lim.error);
          const page = rawPage(args);
          if (page) {
            const extra = lim.value !== undefined ? `${page}&limit=${lim.value}` : page;
            return envelope(applyLimit(await jsonReq(`${actPath}${extra}`, key), lim.value), 'jobs');
          }
          const now = Date.now();
          let since: number | undefined;
          try {
            since = nonEmpty(args.since) ? parseSince(String(args.since), now) : undefined;
          } catch (e) {
            return fail('jobs', 'INVALID_ARGS', (e as Error).message);
          }
          const { rows: acts, truncated } = await listAll(
            actPath,
            key,
            lim.value !== undefined ? { limit: String(lim.value) } : {},
          );
          const rows = select(
            acts,
            {
              status: nonEmpty(args.status),
              study: nonEmpty(args.study_id) ?? nonEmpty(args.study),
              queue: nonEmpty(args.queue),
              target: nonEmpty(args.target),
              since,
            },
            lim.value ?? 20,
          );
          return envelope(
            { fetched: acts.length, truncated, shown: rows.length, jobs: rows.map((r) => summary(r, now, false)) },
            'jobs',
          );
        }

        case 'status': {
          const targetId = String(args.id ?? args.run_id ?? '').trim();
          if (!targetId) return fail('status', 'INVALID_ARGS', 'id required');
          const sq = qs({ id: targetId, project: args.project });

          // 1. Check runs first.
          try {
            const runsBody = await jsonReq(`/v1/research/runs${sq}`, key);
            if (hasRows(runsBody)) {
              const out =
                runsBody && typeof runsBody === 'object' && !Array.isArray(runsBody)
                  ? { kind: 'run', ...(runsBody as Record<string, unknown>) }
                  : runsBody;
              return envelope(out, 'status');
            }
          } catch (e) {
            if (e instanceof SignedOut || e instanceof RunCredentialError) throw e;
            if (!String((e as Error)?.message).startsWith('404')) throw e;
          }

          // 2. Fall back to studies (and attach a compact runs summary if available).
          try {
            const studiesBody = await jsonReq(`/v1/research/studies${sq}`, key);
            if (hasRows(studiesBody)) {
              const out: Record<string, unknown> =
                studiesBody && typeof studiesBody === 'object' && !Array.isArray(studiesBody)
                  ? { ...(studiesBody as Record<string, unknown>), kind: 'study' }
                  : { kind: 'study', data: studiesBody };
              try {
                const runsResp = await jsonReq(
                  `/v1/research/runs${qs({ study: targetId, project: args.project })}`,
                  key,
                );
                const cap = typeof args.limit === 'number' && args.limit > 0 ? Math.floor(args.limit) : 10;
                out.runs_summary = summarizeStudyRuns(runsResp, cap);
              } catch {}
              return envelope(out, 'status');
            }
          } catch (e) {
            if (e instanceof SignedOut || e instanceof RunCredentialError) throw e;
          }

          // 3. Fall back to workflow activities for a matching job ID.
          const nsCheck = validateNamespace(args.namespace);
          if (!nsCheck.ok) return fail('status', 'INVALID_ARGS', nsCheck.error);
          try {
            const act = await onJob(
              targetId,
              nonEmpty(args.run_id) ?? nonEmpty(args.runId),
              '',
              key,
              'GET',
              undefined,
              undefined,
              activitiesPath(nsCheck.value),
            );
            const jobOut = args.full === true ? act : summary(act as any, Date.now(), false);
            const out =
              jobOut && typeof jobOut === 'object' && !Array.isArray(jobOut)
                ? { ...(jobOut as Record<string, unknown>), kind: 'job' }
                : { kind: 'job', data: jobOut };
            return envelope(out, 'status');
          } catch (e) {
            if (e instanceof SignedOut || e instanceof RunCredentialError) throw e;
          }

          return envelope(
            { id: targetId, found: false, total: 0, data: [], checked: ['runs', 'studies', 'jobs'] },
            'status',
          );
        }

        case 'start': {
          const endpoint =
            args.kind === 'study'
              ? '/v1/research/studies'
              : args.kind === 'experiment'
                ? '/v1/research/experiments'
                : '/v1/research/runs';
          return envelope(await jsonReq(endpoint, key, 'POST', args.body ?? args, idempotencyKey), 'start');
        }

        case 'ledger': {
          if (args.body) {
            return envelope(await jsonReq('/v1/research/evidence', key, 'POST', args.body, idempotencyKey), 'ledger');
          }
          const lim = validateLimit(args.limit);
          if (!lim.ok) return fail('ledger', 'INVALID_ARGS', lim.error);
          const q = qs({
            id: args.id,
            benchmark: args.benchmark,
            system: args.system,
            completion: args.completion,
            project: args.project,
            limit: lim.value !== undefined ? String(lim.value) : undefined,
          });
          return envelope(applyLimit(await jsonReq(`/v1/research/evidence${q}`, key), lim.value), 'ledger');
        }

        case 'artifacts': {
          if (args.content_b64) {
            return envelope(
              await jsonReq(
                '/v1/research/artifacts',
                key,
                'POST',
                {
                  content: args.content_b64,
                  kind: args.kind || 'report',
                  run_id: args.run_id || args.id || 'standalone',
                },
                idempotencyKey,
              ),
              'artifacts',
            );
          }
          if (args.sha256) {
            return envelope(await jsonReq(`/v1/research/artifacts/${encodeURIComponent(args.sha256)}`, key), 'artifacts');
          }
          return envelope(await jsonReq(`/v1/research/artifacts${qstr}`, key), 'artifacts');
        }

        case 'candidates': {
          const sub = (nonEmpty(args.subaction) ?? nonEmpty(args.op) ?? '').toLowerCase();
          const targetId = nonEmpty(args.id) ?? '';
          const cqs = qs({
            project: args.project,
            family: args.family,
            benchmark: args.benchmark,
            system: args.system,
          });
          switch (sub) {
            case '':
            case 'ls':
            case 'list': {
              if (sub === '' && args.body) {
                return envelope(
                  await jsonReq('/v1/research/candidates', key, 'POST', args.body, idempotencyKey),
                  'candidates',
                );
              }
              const listQs = qs({
                id: args.id,
                project: args.project,
                family: args.family,
                benchmark: args.benchmark,
                system: args.system,
              });
              const base = args.frontier ? '/v1/research/candidates/frontier' : '/v1/research/candidates';
              return envelope(await jsonReq(`${base}${listQs}`, key), 'candidates');
            }

            case 'frontier':
              return envelope(await jsonReq(`/v1/research/candidates/frontier${cqs}`, key), 'candidates');

            case 'create': {
              if (!args.body || typeof args.body !== 'object' || Array.isArray(args.body)) {
                return fail('candidates', 'INVALID_ARGS', 'body object required for candidates create');
              }
              return envelope(
                await jsonReq('/v1/research/candidates', key, 'POST', args.body, idempotencyKey),
                'candidates',
              );
            }

            case 'propose':
              return envelope(
                await jsonReq('/v1/research/candidates', key, 'POST', args.body ?? {}, idempotencyKey),
                'candidates',
              );

            case 'qualify':
            case 'retract': {
              if (!targetId) return fail('candidates', 'INVALID_ARGS', `id required for candidates ${sub}`);
              return envelope(
                await jsonReq(
                  `/v1/research/candidates/${encodeURIComponent(targetId)}/${sub}`,
                  key,
                  'POST',
                  args.body ?? {},
                  idempotencyKey,
                ),
                'candidates',
              );
            }

            default:
              return fail(
                'candidates',
                'INVALID_ARGS',
                `unknown candidates subaction "${sub}": must be one of: list, frontier, create, qualify, retract`,
              );
          }
        }

        case 'compare': {
          const a = nonEmpty(args.baseline) ?? nonEmpty(args.run_a) ?? nonEmpty(args.a);
          const b = nonEmpty(args.candidate) ?? nonEmpty(args.run_b) ?? nonEmpty(args.b);
          if (!a || !b) {
            return fail('compare', 'INVALID_ARGS', 'baseline/run_a and candidate/run_b required for compare');
          }
          return envelope(
            await jsonReq(`/v1/research/compare${qs({ a, b, project: args.project })}`, key),
            'compare',
          );
        }

        case 'queue': {
          const sub = (nonEmpty(args.subaction) ?? nonEmpty(args.op) ?? 'ls').toLowerCase();

          switch (sub) {
            case 'ls':
            case 'list': {
              const page = rawPage(args);
              if (page) return envelope(await jsonReq(`${GPU_ACTIVITIES_PATH}${page}`, key), 'queue');
              const limit = args.limit === undefined ? 20 : Number(args.limit);
              if (!Number.isInteger(limit) || limit <= 0) {
                return fail('queue', 'INVALID_ARGS', 'limit must be a positive whole number');
              }
              const now = Date.now();
              let since: number | undefined;
              try {
                since = nonEmpty(args.since) ? parseSince(String(args.since), now) : undefined;
              } catch (e) {
                return fail('queue', 'INVALID_ARGS', (e as Error).message);
              }
              const { rows: acts, truncated } = await listAll(GPU_ACTIVITIES_PATH, key);
              const rows = select(
                acts,
                {
                  status: nonEmpty(args.status),
                  study: nonEmpty(args.study_id) ?? nonEmpty(args.study),
                  queue: nonEmpty(args.queue),
                  target: nonEmpty(args.target),
                  since,
                },
                limit,
              );
              return envelope(
                { fetched: acts.length, truncated, shown: rows.length, jobs: rows.map((r) => summary(r, now, false)) },
                'queue',
              );
            }

            case 'fleet':
            case 'workers':
              return envelope(await jsonReq(FLEET_WORKERS_PATH, key), 'queue');

            case 'get':
            case 'status': {
              const targetId = nonEmpty(args.id);
              if (!targetId) return fail('queue', 'INVALID_ARGS', 'id required for queue get');
              const act = await onJob(targetId, nonEmpty(args.run_id) ?? nonEmpty(args.runId), '', key);
              return envelope(args.full === true ? act : summary(act as any, Date.now(), false), 'queue');
            }

            case 'cancel': {
              const targetId = nonEmpty(args.id);
              if (!targetId) return fail('queue', 'INVALID_ARGS', 'id required for queue cancel');
              const reason = nonEmpty(args.reason) ?? nonEmpty(args.body?.reason) ?? 'cancelled via mcp';
              return envelope(
                await onJob(
                  targetId,
                  nonEmpty(args.run_id) ?? nonEmpty(args.runId),
                  '/cancel',
                  key,
                  'POST',
                  { reason },
                  idempotencyKey,
                ),
                'queue',
              );
            }

            case 'submit':
            case 'enqueue': {
              const cls = validateQueueClass(args.class);
              if (!cls.ok) return fail('queue', 'INVALID_ARGS', cls.error);
              const tgt = validateQueueTarget(args.target);
              if (!tgt.ok) return fail('queue', 'INVALID_ARGS', tgt.error);

              const command = nonEmpty(args.command) ?? nonEmpty(args.body?.command);
              if (!command) return fail('queue', 'INVALID_ARGS', 'command required for queue submit');

              if (args.max_compute_seconds !== undefined && (typeof args.max_compute_seconds !== 'number' || !Number.isFinite(args.max_compute_seconds) || args.max_compute_seconds <= 0)) {
                return fail('queue', 'INVALID_ARGS', 'max_compute_seconds must be > 0');
              }
              if (args.memory_gb !== undefined && (typeof args.memory_gb !== 'number' || !Number.isFinite(args.memory_gb) || args.memory_gb <= 0)) {
                return fail('queue', 'INVALID_ARGS', 'memory_gb must be > 0');
              }
              if (args.disk_gb !== undefined && (typeof args.disk_gb !== 'number' || !Number.isFinite(args.disk_gb) || args.disk_gb <= 0)) {
                return fail('queue', 'INVALID_ARGS', 'disk_gb must be > 0');
              }

              const activityId = nonEmpty(args.id) ?? nextGpuJobId();
              const runId = nonEmpty(args.run_id) ?? nonEmpty(args.runId) ?? activityId;
              const taskQueue = `queue:${tgt.value}.${cls.value}`;
              const activityType = nonEmpty(args.kind) ?? 'hanzod.run';

              const input: Record<string, unknown> =
                args.body && typeof args.body === 'object' && !Array.isArray(args.body)
                  ? { ...args.body }
                  : {};
              input.command = command;
              input.class = cls.value;
              input.target = tgt.value;
              if (nonEmpty(args.required_backend)) input.required_backend = nonEmpty(args.required_backend);
              if (args.memory_gb !== undefined) input.memory_gb = args.memory_gb;
              // The worker runs hanzod.run only with a whole-GiB memory_gb; refuse here, not after claim.
              if (activityType === 'hanzod.run' && !(Number.isInteger(input.memory_gb) && (input.memory_gb as number) > 0)) {
                return fail('queue', 'INVALID_ARGS', 'memory_gb (whole GiB, > 0) is required for hanzod.run queue submit');
              }
              if (args.disk_gb !== undefined) input.disk_gb = args.disk_gb;
              if (args.max_compute_seconds !== undefined) input.max_compute_seconds = args.max_compute_seconds;
              if (nonEmpty(args.candidate_id)) input.candidate_id = nonEmpty(args.candidate_id);
              if (nonEmpty(args.study_id)) input.study_id = nonEmpty(args.study_id);
              if (nonEmpty(args.benchmark)) input.benchmark = nonEmpty(args.benchmark);
              if (typeof args.sync_cloud === 'boolean') input.sync_cloud = args.sync_cloud;
              if (args.artifact_paths !== undefined) {
                const ap = artifactPaths(args.artifact_paths);
                if (!ap.ok) return fail('queue', 'INVALID_ARGS', ap.error);
                if (ap.value.length) input.artifact_paths = ap.value;
              }
              if (nonEmpty(args.project)) input.project = nonEmpty(args.project);

              const payload: Record<string, unknown> = {
                activityId,
                runId,
                activityType: { name: activityType },
                taskQueue,
                input,
              };
              if (args.max_compute_seconds !== undefined) {
                payload.startToCloseTimeout = `${Math.floor(args.max_compute_seconds)}s`;
              }

              return envelope(
                await jsonReq(GPU_ACTIVITIES_PATH, key, 'POST', payload, idempotencyKey),
                'queue',
              );
            }

            case 'schedules':
            case 'schedule': {
              if (args.body) {
                return envelope(
                  await jsonReq(GPU_SCHEDULES_PATH, key, 'POST', args.body, idempotencyKey),
                  'queue',
                );
              }
              return envelope(await jsonReq(GPU_SCHEDULES_PATH, key), 'queue');
            }

            default:
              return fail(
                'queue',
                'INVALID_ARGS',
                `unknown queue subaction "${sub}": must be one of: ls, fleet, get, submit, cancel, schedules, schedule`,
              );
          }
        }

        case 'dispatch': {
          const sub = (nonEmpty(args.subaction) ?? nonEmpty(args.op) ?? '').toLowerCase();
          if (sub === 'cancel') {
            const idCheck = validateDispatchId(args.id ?? args.run_id);
            if (!idCheck.ok) return fail('dispatch', 'INVALID_ARGS', idCheck.error);
            const reason = nonEmpty(args.reason) ?? nonEmpty(args.body?.reason);
            const payload = reason ? { reason } : {};
            return envelope(
              await jsonReq(
                `${RESEARCH_DISPATCH_PATH}/${encodeURIComponent(idCheck.value)}/cancel`,
                key,
                'POST',
                payload,
                idempotencyKey,
              ),
              'dispatch',
            );
          }
          if (sub && sub !== 'submit' && sub !== 'run') {
            return fail('dispatch', 'INVALID_ARGS', `unknown dispatch subaction "${sub}": must be one of: submit, cancel`);
          }

          const kindCheck = validateDispatchKind(args.kind ?? args.body?.kind);
          if (!kindCheck.ok) return fail('dispatch', 'INVALID_ARGS', kindCheck.error);

          const command = nonEmpty(args.command) ?? nonEmpty(args.body?.command);
          if (!command) return fail('dispatch', 'INVALID_ARGS', 'command required for dispatch');

          const rawBudget =
            args.budget_micro_usd !== undefined
              ? args.budget_micro_usd
              : args.budgetMicroUsd !== undefined
                ? args.budgetMicroUsd
                : args.body?.budget_micro_usd;
          const budgetCheck = validatePositiveInt('budget_micro_usd', rawBudget);
          if (!budgetCheck.ok) return fail('dispatch', 'INVALID_ARGS', budgetCheck.error);

          const rawTimeout =
            args.timeout_seconds !== undefined
              ? args.timeout_seconds
              : args.timeoutSeconds !== undefined
                ? args.timeoutSeconds
                : args.body?.timeout_seconds;
          const timeoutCheck = validatePositiveInt('timeout_seconds', rawTimeout);
          if (!timeoutCheck.ok) return fail('dispatch', 'INVALID_ARGS', timeoutCheck.error);

          const repo = nonEmpty(args.repo) ?? nonEmpty(args.body?.repo);
          const gitRef = nonEmpty(args.ref) ?? nonEmpty(args.git_ref) ?? nonEmpty(args.body?.ref);
          const studyId = nonEmpty(args.study_id) ?? nonEmpty(args.study) ?? nonEmpty(args.body?.study_id);
          const experimentId = nonEmpty(args.experiment_id) ?? nonEmpty(args.body?.experiment_id);
          const dispatchIdem = idempotencyKey ?? nonEmpty(args.body?.idempotency_key);

          const payload: Record<string, unknown> =
            args.body && typeof args.body === 'object' && !Array.isArray(args.body)
              ? { ...args.body }
              : {};
          payload.kind = kindCheck.value;
          payload.command = command;
          if (repo) payload.repo = repo;
          if (gitRef) payload.ref = gitRef;
          if (studyId) payload.study_id = studyId;
          if (experimentId) payload.experiment_id = experimentId;
          if (budgetCheck.value !== undefined) payload.budget_micro_usd = budgetCheck.value;
          if (timeoutCheck.value !== undefined) payload.timeout_seconds = timeoutCheck.value;
          if (dispatchIdem) payload.idempotency_key = dispatchIdem;

          return envelope(
            await jsonReq(RESEARCH_DISPATCH_PATH, key, 'POST', payload, dispatchIdem),
            'dispatch',
          );
        }

        case 'cancel': {
          const idCheck = validateDispatchId(args.id ?? args.run_id);
          if (!idCheck.ok) return fail('cancel', 'INVALID_ARGS', idCheck.error);
          const reason = nonEmpty(args.reason) ?? nonEmpty(args.body?.reason);
          const payload = reason ? { reason } : {};
          return envelope(
            await jsonReq(
              `${RESEARCH_DISPATCH_PATH}/${encodeURIComponent(idCheck.value)}/cancel`,
              key,
              'POST',
              payload,
              idempotencyKey,
            ),
            'cancel',
          );
        }

        case 'lineage': {
          const targetId = String(args.id ?? '').trim();
          const kind = String(args.kind ?? 'evidence').trim().toLowerCase();
          if (kind === 'experiment') {
            const path = targetId
              ? `/v1/research/experiments/${encodeURIComponent(targetId)}/versions${qs({ project: args.project })}`
              : `/v1/research/experiments/versions${qstr}`;
            return envelope(await jsonReq(path, key), 'lineage');
          }
          if (!targetId) return fail('lineage', 'INVALID_ARGS', 'id required for evidence lineage query (or set kind="experiment")');
          return envelope(
            await jsonReq(`/v1/research/evidence/${encodeURIComponent(targetId)}/dependents${qs({ project: args.project })}`, key),
            'lineage',
          );
        }

        case 'evaluations': {
          const op = String(args.op || '').trim().toLowerCase();
          if (op === 'compare' || (args.run_a && args.run_b)) {
            if (!args.run_a || !args.run_b) {
              return fail('evaluations', 'INVALID_ARGS', 'run_a and run_b required for comparison');
            }
            return envelope(
              await jsonReq(`/v1/research/compare${qs({ a: String(args.run_a), b: String(args.run_b), project: args.project })}`, key),
              'evaluations',
            );
          }
          if (args.body) {
            return envelope(
              await jsonReq('/v1/research/evaluations', key, 'POST', args.body, idempotencyKey),
              'evaluations',
            );
          }
          return envelope(await jsonReq(`/v1/research/evaluations${qstr}`, key), 'evaluations');
        }

        case 'replicate': {
          const targetId = String(args.id ?? '').trim();
          if (targetId) {
            return envelope(
              await jsonReq(
                `/v1/research/claims/${encodeURIComponent(targetId)}/replicate`,
                key,
                'POST',
                args.body ?? {},
                idempotencyKey,
              ),
              'replicate',
            );
          }
          if (args.body) {
            return envelope(await jsonReq('/v1/research/claims', key, 'POST', args.body, idempotencyKey), 'replicate');
          }
          return envelope(await jsonReq(`/v1/research/claims${qstr}`, key), 'replicate');
        }

        case 'evidence': {
          const targetId = String(args.id ?? '').trim();
          if (args.body) {
            return envelope(
              await jsonReq('/v1/research/evidence', key, 'POST', args.body, idempotencyKey),
              'evidence',
            );
          }
          if (targetId) {
            return envelope(
              await jsonReq(`/v1/research/evidence/${encodeURIComponent(targetId)}${qs({ project: args.project })}`, key),
              'evidence',
            );
          }
          return envelope(await jsonReq(`/v1/research/evidence${qstr}`, key), 'evidence');
        }

        case 'release_status': {
          const kind = String(args.kind ?? 'decisions').trim().toLowerCase();
          const path =
            kind === 'commitments'
              ? `/v1/research/commitments${qstr}`
              : kind === 'standard'
                ? `/v1/research/standard${qstr}`
                : `/v1/research/decisions${qstr}`;
          return envelope(await jsonReq(path, key), 'release_status');
        }

        case 'search': {
          const query = String(args.query ?? args.q ?? '').trim();
          if (!query) return fail('research', 'INVALID_ARGS', 'query required');
          const rawMode = String(args.mode ?? 'research').trim().toLowerCase();
          if (rawMode !== '' && rawMode !== 'research' && rawMode !== 'deep') {
            return fail(
              'research',
              'INVALID_ARGS',
              `unknown mode "${rawMode}": research accepts "research" (or its retired name "deep")`,
            );
          }
          const r = await hanzoFetch(`${apiBase()}/v1/ask`, {
            method: 'POST',
            headers: {
              'Content-Type': 'application/json',
              Accept: 'text/event-stream',
              Authorization: `Bearer ${key}`,
            },
            body: JSON.stringify({ q: query, mode: 'research' }),
          });
          const raw = await r.text();
          if (!r.ok) return fail('research', 'UPSTREAM', `${r.status} ${raw.trim()}`);
          const folded = foldStream(decodeFrames(raw));
          folded.query = query;
          return envelope(folded, 'research');
        }

        default:
          return fail(action, 'INVALID_ARGS', `action must be one of: ${ACTIONS.join(', ')}`);
      }
    } catch (e: any) {
      const code = e instanceof SignedOut ? 'SIGNED_OUT' : e instanceof RunCredentialError ? 'NO_API_KEY' : 'UPSTREAM';
      return fail(action, code, e?.message || String(e));
    }
  },
};

export const researchTools: Tool[] = [researchTool];
