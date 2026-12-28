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
 *   candidates     GET/POST /v1/research/candidates (list, frontier, create, qualify, retract)
 *   compare        GET  /v1/research/compare (baseline vs candidate)
 *   correlate      GET  /v1/research/correlate (cross-agent correlation leaderboard)
 *   machines       GET  /v1/fleet/workers
 *   jobs           GET/POST /v1/flow/namespaces/runs/activities (list: newest first, filtered, a summary per run; cancel; submit)
 *   schedule       GET/POST/DELETE /v1/flow/namespaces/runs/schedules (list, create, describe, trigger, pause, resume, delete)
 *   lineage        GET  /v1/research/evidence/:id/dependents | /v1/research/experiments[/:id]/versions
 *   evaluations    GET/POST /v1/research/evaluations | GET /v1/research/compare
 *   replicate      POST /v1/research/claims/:id/replicate | GET/POST /v1/research/claims
 *   evidence       GET/POST /v1/research/evidence[/:id]
 *   release_status GET  /v1/research/{decisions|commitments|standard}
 */

import { Tool, ToolResult } from '../types/index.js';
import { liveRequest, validZooResult } from './zoo-research.js';
import { registration, acknowledged, assignedStart, assignmentSchema, assignedPost } from './research-registration.js';
import { listScienceRuns, ScienceListingError } from './research-runs.js';
import { applyHanzoOrgHeader, hanzoFetch, requireHanzoToken, SignedOut } from './hanzo-auth.js';
import {
  artifactPaths,
  entries,
  nextCursor,
  needsLookup,
  parseSince,
  resolveMachine,
  resolveRun,
  select,
  summary,
} from './research-queue.js';

const DEFAULT_RUNS_NAMESPACE = 'runs';
const FLOW_ACTIVITIES_PATH = '/v1/flow/namespaces/runs/activities';
const FLEET_WORKERS_PATH = '/v1/fleet/workers';
const FLOW_SCHEDULES_PATH = '/v1/flow/namespaces/runs/schedules';
export const FLOW_EVENTS_PATH = '/v1/flow/events';
const RESEARCH_DISPATCH_PATH = '/v1/research/dispatch';
const VALID_GPU_CLASSES = new Set(['p1', 'p2', 'p3', 'p4']);
const VALID_DISPATCH_KINDS = new Set(['build', 'test', 'train', 'bench']);
const SAFE_DISPATCH_ID_RE = /^[A-Za-z0-9._:-]+$/;
let gpuJobSeq = 1;

const CANDIDATES_VERBS = ['list', 'frontier', 'create', 'qualify', 'retract'];
const CANDIDATES_MEANT: Record<string, string> = {
  ls: 'use `list`',
  propose: 'use `create`',
};
const JOBS_VERBS = ['list', 'cancel', 'submit'];
const SCHEDULE_VERBS = ['list', 'create', 'describe', 'trigger', 'pause', 'resume', 'delete'];
const SCHEDULE_MEANT: Record<string, string> = {
  ls: 'use `list`',
  rm: 'use `delete`',
  unpause: 'use `resume`',
};

/** Words another surface or an older release spelled for an operation, and what to do instead. */
const RESEARCH_MEANT: Record<string, string> = {
  queue: 'use `jobs`',
  fleet: 'use `machines`',
  workers: 'use `machines`',
  get: 'use `status`',
  show: 'use `status`',
  run: 'use `runs`',
  study: 'use `studies`',
  list: 'use `runs`, `studies` or `jobs`',
  leaderboard: 'use `correlate`',
  compare_agents: 'use `correlate`',
  create: 'use `start`',
  watch: 'watch is a top-level lifecycle verb (GET /v1/flow/events), not a research/science action',
};
const JOBS_MEANT: Record<string, string> = {
  ls: 'use `list`',
  get: 'use `status` (the action)',
  status: 'use `status` (the action)',
  fleet: 'use the `machines` action',
  workers: 'use the `machines` action',
  enqueue: 'use `submit`',
  schedules: 'use the `schedule` action',
  schedule: 'use the `schedule` action',
  watch: 'watch is a top-level lifecycle verb (GET /v1/flow/events), not a jobs subaction',
};

/** The one-line refusal of a word that is no verb: the verb it was meant to be, then every verb. */
function noVerb(group: string, word: string, verbs: readonly string[], meant: Record<string, string>): string {
  const hint = meant[word] ? `; ${meant[word]}` : '';
  return `${group}: no verb \`${word}\`${hint}. Verbs: ${verbs.join(', ')}`;
}

/** The rows of a list answer: the array itself, or the first of `keys` an object holds. */
function rowsOf(body: any, keys: string[]): any[] {
  if (Array.isArray(body)) return body;
  if (body && typeof body === 'object') {
    for (const k of keys) if (Array.isArray(body[k])) return body[k];
  }
  return [];
}

function listLimit(limit: unknown): number {
  return typeof limit === 'number' && Number.isInteger(limit) && limit > 0 ? limit : Number.MAX_SAFE_INTEGER;
}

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
  'live',
  'start',
  'status',
  'ledger',
  'artifacts',
  'search',
  'compare',
  'correlate',
  'machines',
  'jobs',
  'schedule',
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

const DEVICES_PATH = '/v1/devices';

/** A machine name or id as a queue names it: the device id, looked up only when `raw` is a name. */
async function machineId(raw: string, key: string): Promise<{ ok: true; value: string } | { ok: false; error: string }> {
  if (!needsLookup(raw)) return { ok: true, value: raw };
  return resolveMachine(raw, rowsOf(await jsonReq(DEVICES_PATH, key), ['devices', 'data']));
}

const MAX_LIST_PAGES = 50;
const LIST_PAGE_SIZE = '200';

/**
 * Every record of a namespace, following `nextCursor` until it repeats or ends, and
 * whether the page cap cut the listing short with a cursor still pending.
 */
async function listAll(path: string, key: string): Promise<{ rows: any[]; truncated: boolean }> {
  const rows: any[] = [];
  const seen = new Set<string>();
  let cursor: string | undefined;
  let pending = false;
  for (let i = 0; i < MAX_LIST_PAGES; i++) {
    const page = await jsonReq(`${path}${qs({ pageSize: LIST_PAGE_SIZE, cursor })}`, key);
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
): Promise<unknown> {
  const at = (wf: string, run: string) =>
    `${FLOW_ACTIVITIES_PATH}/${encodeURIComponent(wf)}/${encodeURIComponent(run)}${tail}`;
  const run = explicitRunId ?? id;
  try {
    return await jsonReq(at(id, run), key, method, body, idempotencyKey);
  } catch (e) {
    if (explicitRunId || !String((e as Error)?.message).startsWith('404')) throw e;
    const { rows, truncated } = await listAll(FLOW_ACTIVITIES_PATH, key);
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

/** Whether an answer holds a record named by `id`: a row of a list, or the record itself. */
function holdsRecord(body: any, id: string): boolean {
  const named = (r: any) =>
    !!r &&
    typeof r === 'object' &&
    [r.id, r.run_id, r.runId, r.activityId, r.activity_id, r.execution?.workflowId, r.execution?.runId].includes(id);
  return rowsOf(body, ['data', 'runs', 'studies', 'activities', 'jobs', 'items']).some(named) || named(body);
}

/** The job `id` names (by activity id or run id), or undefined when the queue holds none. */
async function findJob(id: string, runId: string | undefined, key: string): Promise<unknown | undefined> {
  try {
    return await onJob(id, runId, '', key);
  } catch (e) {
    const message = String((e as Error)?.message);
    // A listing cut by the page cap cannot say the job is absent.
    if (!/truncated/.test(message) && /^404|not found/i.test(message)) return undefined;
    throw e;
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
  const assigned = assignedPost(method, path, body);
  const r = await hanzoFetch(`${apiBase()}${path}`, {
    method,
    headers,
    ...(path.startsWith('/v1/zoo/') || assigned ? { redirect: 'error' as const, cache: 'no-store' as const } : {}),
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const txt = await r.text();
  if (!r.ok) throw new Error(`${r.status}: ${txt.slice(0, 300)}`);
  return txt ? JSON.parse(txt) : null;
}

export const researchTool: Tool = {
  name: 'research',
  description:
    'Hanzo Science & Research tool (/v1/science + /v1/research evidence, managed dispatch, correlation leaderboard & Model Zoo plane + /v1/flow runs queue & schedules + /v1/fleet workers & reservations + /v1/ask deep cited synthesis): ' +
    'studies, runs, live, start, status, ledger, artifacts, search, candidates, compare, correlate, machines, jobs, schedule, dispatch, cancel, lineage, evaluations, replicate, evidence, release_status.',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...ACTIONS],
        default: 'search',
        description:
          'Research action: studies | runs | live (IAM Zoo fleet, agents are declarations and data contains managed evidence. Filter by system, status, since, cursor or limit) | start | status | ledger | artifacts | search | compare | correlate | machines (/v1/fleet/workers) | jobs (/v1/flow runs: list, cancel, submit) | schedule | dispatch | cancel | candidates | lineage | evaluations | replicate | evidence | release_status',
      },
      subaction: {
        type: 'string',
        description:
          'Sub-action for candidates (list, frontier, create, qualify, retract), jobs (list, cancel, submit) or schedule (list, create, describe, trigger, pause, resume, delete)',
      },
      query: { type: 'string', description: 'Question to research (action=search; alias: q)' },
      mode: {
        type: 'string',
        enum: ['research', 'deep'],
        default: 'research',
        description: 'Answer mode for action=search (research or retired deep)',
      },
      id: { type: 'string', description: 'Study, experiment, run, candidate, claim, evidence, or /v1/flow run activity ID' },
      run_id: { type: 'string', description: 'Optional /v1/flow runId override (status, artifacts, jobs cancel/submit)' },
      family: { type: 'string', description: 'Model Zoo family filter (action=candidates)' },
      frontier: { type: 'boolean', description: 'Return frontier candidates (action=candidates)' },
      baseline: { type: 'string', description: 'Baseline run ID for paired delta comparison (action=compare)' },
      candidate: { type: 'string', description: 'Candidate run ID for paired delta comparison (action=compare)' },
      scientist: {
        type: 'object', additionalProperties: false,
        description: 'Controller declaration for run registration, separate from the system under test.',
        properties: { model: { type: 'string' }, model_revision: { type: 'string' }, harness: { type: 'string' }, host: { type: 'string' } },
      },
      agent_model: { type: 'string', description: 'Filter runs/correlate by agent model provenance' },
      agent_harness: { type: 'string', description: 'Filter runs/correlate by agent harness provenance' },
      mcp_client: { type: 'string', description: 'Filter runs/correlate by MCP client identity' },
      experiment_group: { type: 'string', description: 'Head-to-head experiment group (action=correlate)' },
      baseline_model: { type: 'string', description: 'Baseline agent_model for delta calculation (action=correlate)' },
      baseline_harness: { type: 'string', description: 'Baseline agent_harness (action=correlate)' },
      metric: { type: 'string', description: 'Primary metric to rank by (action=correlate)' },
      source: { type: 'string', enum: ['all', 'runs', 'experiments'], description: 'Record source (action=correlate)' },
      benchmark: { type: 'string', description: 'Benchmark ID (filter runs/ledger/candidates/evaluations or tag jobs submit)' },
      system: { type: 'string', description: 'Filter runs/candidates by system under test' },
      completion: { type: 'string', enum: ['complete', 'partial', 'inconsistent', 'unknown'] },
      project: { type: 'string', description: 'Project sub-scope' },
      sha256: { type: 'string', description: 'Content-addressed artifact SHA-256 (artifacts)' },
      content_b64: { type: 'string', description: 'Base64-encoded artifact bytes to upload (artifacts)' },
      kind: {
        type: 'string',
        description: 'Target kind for start/artifacts/lineage/release_status/jobs submit/dispatch (study, experiment, run, snapshot, report, evidence, decisions, commitments, standard; jobs submit activity type, default hanzod.run; or build, test, train, bench for action=dispatch)',
      },
      idempotency_key: { type: 'string', description: 'Idempotency key header (and body field for action=dispatch) for mutating Research API requests' },
      repo: { type: 'string', description: 'Repository slug or path for managed science dispatch (action=dispatch)' },
      ref: { type: 'string', description: 'Git ref (branch, tag, or commit SHA) for managed science dispatch (action=dispatch)' },
      experiment_id: { type: 'string', description: 'Optional experiment ID linked to a managed science dispatch job (action=dispatch)' },
      budget_micro_usd: { type: 'integer', minimum: 1, description: 'Micro-USD spending cap enforced server-side for managed science dispatch (action=dispatch, e.g. 500000 for $0.50)' },
      timeout_seconds: { type: 'integer', minimum: 1, description: 'Maximum execution duration in seconds for managed science dispatch (action=dispatch)' },
      target: { type: 'string', description: 'Machine name (or <name>.local), device id (dev_<hex> or src_<hex>) or "any" (action=jobs, subaction=submit -> queue:<device id>.<class>; subaction=list filters by machine). A name is resolved to its device id through /v1/devices; an unknown or ambiguous name is refused' },
      class: {
        type: 'string',
        enum: ['p1', 'p2', 'p3', 'p4'],
        default: 'p2',
        description: 'GPU queue priority class (action=jobs, subaction=submit)',
      },
      command: { type: 'string', description: 'Command to execute on the GPU worker (action=jobs, subaction=submit)' },
      required_backend: { type: 'string', description: 'Required compute backend (e.g. cuda, rocm, metal, mlx) for jobs submit' },
      memory_gb: { type: 'number', description: 'Minimum memory requirement in GB (action=jobs, subaction=submit)' },
      disk_gb: { type: 'number', description: 'Minimum disk space requirement in GB (action=jobs, subaction=submit)' },
      max_compute_seconds: { type: 'integer', description: 'Maximum compute duration in seconds (action=jobs, subaction=submit)' },
      candidate_id: { type: 'string', description: 'Optional Model Zoo candidate specimen ID linked to a GPU job' },
      study_id: { type: 'string', description: 'Study ID linked to a run (subaction=submit) or to filter by (subaction=list)' },
      sync_cloud: { type: 'boolean', description: 'Whether the GPU job should sync outputs/evidence to Hanzo Cloud' },
      reason: { type: 'string', description: 'Cancellation reason (action=jobs, subaction=cancel)' },
      artifact_paths: {
        type: 'array',
        items: { type: 'string' },
        maxItems: 16,
        description: 'Workspace-relative files the job leaves, uploaded as artifacts of the run: at most 16, no leading /, no .. (action=jobs, subaction=submit)',
      },
      status: { type: 'string', description: 'Only this state: scheduled | started | completed | failed | canceled (action=jobs, subaction=list)' },
      queue: { type: 'string', description: 'Only this queue, e.g. queue:host-a.p3 (action=jobs, subaction=list)' },
      key: { type: 'string', description: 'Measurement identity for the runs listing' },
      category: { type: 'string', description: 'Narrow measures by category (action=runs)' },
      study: { type: 'string', description: 'Study ID for runs or correlation' },
      view: { type: 'string', enum: ['summary', 'attribution'], description: 'Run summary or attribution only. Recorded provenance does not imply live execution.' },
      since: { type: 'string', description: 'RFC3339 lower bound on run start time. For jobs, a duration or start date.' },
      until: { type: 'string', description: 'RFC3339 upper bound on run start time' },
      limit: { type: 'integer', minimum: 1, description: 'Maximum number of items to return (runs, studies, machines, jobs, ledger); jobs list newest first, 20 by default' },
      full: { type: 'boolean', description: 'Return the complete raw job record, input and result included, instead of the summary (action=status, for a job id)' },
      cursor: { type: 'string', description: 'Resume runs with the previous next value and the same filters, or jobs with nextCursor.' },
      page_size: { type: 'integer', description: 'Server page size. For runs, 1–200, at most 50 pages per call. For jobs, return raw activities.' },
      body: {
        type: 'object', description: 'Write payload. For start with kind run, supply a run or runs envelope. A single unscored run can link its exact Tasks assignment.',
        properties: { assignment: assignmentSchema, runs: { items: { properties: { assignment: assignmentSchema } } } },
      },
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
          return envelope(await jsonReq(`/v1/research/studies${qstr}`, key), 'studies');

        case 'live': {
          let path: string;
          try {
            path = liveRequest(args);
          } catch (error) {
            return fail(action, 'INVALID_ARGS', (error as Error).message);
          }
          let data: unknown;
          try {
            data = await jsonReq(path, key);
          } catch (error) {
            if (error instanceof SignedOut || error instanceof RunCredentialError) throw error;
            return fail(action, 'UPSTREAM', 'Private Zoo fleet unavailable');
          }
          if (!validZooResult('fleet', data, true)) return fail(action, 'INCOMPLETE', 'Zoo did not return managed fleet evidence');
          return envelope(data, action);
        }

        case 'runs': {
          try {
            const data = await listScienceRuns(args, query => jsonReq('/v1/research/runs?' + query, key));
            return envelope(data, 'runs');
          } catch (error) {
            if (error instanceof ScienceListingError) return fail('runs', error.code, error.message);
            throw error;
          }
        }

        case 'status': {
          const targetId = String(args.id ?? args.run_id ?? '').trim();
          if (!targetId) return fail('status', 'INVALID_ARGS', 'id required');
          let run: unknown;
          let missing: Error | undefined;
          try {
            run = await jsonReq(`/v1/research/runs${qs({ id: targetId, project: args.project })}`, key);
          } catch (e) {
            if (!String((e as Error)?.message).startsWith('404')) throw e;
            missing = e as Error;
          }
          if (!missing && holdsRecord(run, targetId)) return envelope(run, 'status');
          // Not a run: a GPU job is named by its activity id, or by its run id.
          const job = await findJob(targetId, nonEmpty(args.id) ? (nonEmpty(args.run_id) ?? nonEmpty(args.runId)) : undefined, key);
          if (job) {
            return envelope(
              { kind: 'job', id: targetId, data: args.full === true ? job : summary(job as any, Date.now(), false) },
              'status',
            );
          }
          if (missing) throw missing;
          return envelope(run, 'status');
        }

        case 'start': {
          const kind = args.kind ?? 'run';
          if (kind === 'study' || kind === 'experiment') {
            try {
              assignedStart(args);
            } catch (error) {
              return fail(action, 'INVALID_ARGS', (error as Error).message);
            }
            const endpoint = kind === 'study' ? '/v1/research/studies' : '/v1/research/experiments';
            return envelope(await jsonReq(endpoint, key, 'POST', args.body ?? args, idempotencyKey), 'start');
          }
          if (kind !== 'run') return fail(action, 'INVALID_ARGS', 'Expected study, experiment or run');
          let request: ReturnType<typeof registration>;
          try {
            request = registration(args);
          } catch (error) {
            return fail(action, 'INVALID_ARGS', (error as Error).message);
          }
          const receipt = await jsonReq('/v1/research/runs', key, 'POST', request, idempotencyKey);
          if (!acknowledged(receipt, request))
            return fail(action, 'INCOMPLETE', 'Missing Science registration or assignment acknowledgement. Reconcile the existing run before retrying.');
          return envelope(receipt, 'start');
        }

        case 'ledger': {
          if (args.body) {
            return envelope(await jsonReq('/v1/research/evidence', key, 'POST', args.body, idempotencyKey), 'ledger');
          }
          return envelope(await jsonReq(`/v1/research/evidence${qstr}`, key), 'ledger');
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
          const sub = (nonEmpty(args.subaction) ?? '').toLowerCase();
          const targetId = nonEmpty(args.id) ?? '';
          const cqs = qs({
            project: args.project,
            family: args.family,
            benchmark: args.benchmark,
            system: args.system,
          });
          switch (sub) {
            case '':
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
              return fail('candidates', 'INVALID_ARGS', noVerb('candidates', sub, CANDIDATES_VERBS, CANDIDATES_MEANT));
          }
        }

        case 'compare': {
          const a = nonEmpty(args.baseline);
          const b = nonEmpty(args.candidate);
          if (!a || !b) {
            return fail('compare', 'INVALID_ARGS', 'baseline and candidate required for compare');
          }
          return envelope(
            await jsonReq(`/v1/research/compare${qs({ a, b, project: args.project })}`, key),
            'compare',
          );
        }

        case 'correlate': {
          const cqs = qs({
            project: args.project,
            experiment_group: args.experiment_group,
            benchmark: args.benchmark,
            study: nonEmpty(args.study) ?? nonEmpty(args.study_id),
            metric: args.metric,
            agent_model: args.agent_model,
            agent_harness: args.agent_harness,
            mcp_client: args.mcp_client,
            completion: args.completion,
            baseline_model: args.baseline_model,
            baseline_harness: args.baseline_harness,
            source: args.source,
          });
          return envelope(await jsonReq(`/v1/research/correlate${cqs}`, key), 'correlate');
        }

        case 'machines': {
          const raw = await jsonReq(FLEET_WORKERS_PATH, key);
          const data = rowsOf(raw, ['workers', 'data', 'machines']).slice(0, listLimit(args.limit));
          return envelope({ count: data.length, data }, 'machines');
        }

        case 'jobs': {
          const sub = (nonEmpty(args.subaction) ?? 'list').toLowerCase();

          switch (sub) {
            case 'list': {
              const page = rawPage(args);
              if (page) return envelope(await jsonReq(`${FLOW_ACTIVITIES_PATH}${page}`, key), 'jobs');
              const limit = args.limit === undefined ? 20 : Number(args.limit);
              if (!Number.isInteger(limit) || limit <= 0) {
                return fail('jobs', 'INVALID_ARGS', 'limit must be a positive whole number');
              }
              const now = Date.now();
              let since: number | undefined;
              try {
                since = nonEmpty(args.since) ? parseSince(String(args.since), now) : undefined;
              } catch (e) {
                return fail('jobs', 'INVALID_ARGS', (e as Error).message);
              }
              let target = nonEmpty(args.target);
              if (target) {
                const m = await machineId(target, key);
                if (!m.ok) return fail('jobs', 'INVALID_ARGS', m.error);
                target = m.value;
              }
              const { rows: acts, truncated } = await listAll(FLOW_ACTIVITIES_PATH, key);
              const rows = select(
                acts,
                {
                  status: nonEmpty(args.status),
                  study: nonEmpty(args.study_id) ?? nonEmpty(args.study),
                  queue: nonEmpty(args.queue),
                  target,
                  since,
                },
                limit,
              );
              return envelope(
                {
                  namespace: DEFAULT_RUNS_NAMESPACE,
                  count: rows.length,
                  fetched: acts.length,
                  truncated,
                  data: rows.map((r) => summary(r, now, false)),
                },
                'jobs',
              );
            }

            case 'cancel': {
              const targetId = nonEmpty(args.id);
              if (!targetId) return fail('jobs', 'INVALID_ARGS', 'id required for jobs cancel');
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
                'jobs',
              );
            }

            case 'submit': {
              const cls = validateQueueClass(args.class);
              if (!cls.ok) return fail('jobs', 'INVALID_ARGS', cls.error);
              const tgt = validateQueueTarget(args.target);
              if (!tgt.ok) return fail('jobs', 'INVALID_ARGS', tgt.error);
              const machine = await machineId(tgt.value, key);
              if (!machine.ok) return fail('jobs', 'INVALID_ARGS', machine.error);

              const command = nonEmpty(args.command) ?? nonEmpty(args.body?.command);
              if (!command) return fail('jobs', 'INVALID_ARGS', 'command required for jobs submit');

              if (args.max_compute_seconds !== undefined && (typeof args.max_compute_seconds !== 'number' || !Number.isFinite(args.max_compute_seconds) || args.max_compute_seconds <= 0)) {
                return fail('jobs', 'INVALID_ARGS', 'max_compute_seconds must be > 0');
              }
              if (args.memory_gb !== undefined && (typeof args.memory_gb !== 'number' || !Number.isFinite(args.memory_gb) || args.memory_gb <= 0)) {
                return fail('jobs', 'INVALID_ARGS', 'memory_gb must be > 0');
              }
              if (args.disk_gb !== undefined && (typeof args.disk_gb !== 'number' || !Number.isFinite(args.disk_gb) || args.disk_gb <= 0)) {
                return fail('jobs', 'INVALID_ARGS', 'disk_gb must be > 0');
              }

              const activityId = nonEmpty(args.id) ?? nextGpuJobId();
              const runId = nonEmpty(args.run_id) ?? nonEmpty(args.runId) ?? activityId;
              const taskQueue = `queue:${machine.value}.${cls.value}`;
              const activityType = nonEmpty(args.kind) ?? 'hanzod.run';

              const input: Record<string, unknown> =
                args.body && typeof args.body === 'object' && !Array.isArray(args.body)
                  ? { ...args.body }
                  : {};
              input.command = command;
              input.class = cls.value;
              input.target = machine.value;
              if (nonEmpty(args.required_backend)) input.required_backend = nonEmpty(args.required_backend);
              if (args.memory_gb !== undefined) input.memory_gb = args.memory_gb;
              // The worker runs hanzod.run only with a whole-GiB memory_gb; refuse here, not after claim.
              if (activityType === 'hanzod.run' && !(Number.isInteger(input.memory_gb) && (input.memory_gb as number) > 0)) {
                return fail('jobs', 'INVALID_ARGS', 'memory_gb (whole GiB, > 0) is required for hanzod.run jobs submit');
              }
              if (args.disk_gb !== undefined) input.disk_gb = args.disk_gb;
              if (args.max_compute_seconds !== undefined) input.max_compute_seconds = args.max_compute_seconds;
              if (nonEmpty(args.candidate_id)) input.candidate_id = nonEmpty(args.candidate_id);
              if (nonEmpty(args.study_id)) input.study_id = nonEmpty(args.study_id);
              if (nonEmpty(args.benchmark)) input.benchmark = nonEmpty(args.benchmark);
              if (typeof args.sync_cloud === 'boolean') input.sync_cloud = args.sync_cloud;
              if (args.artifact_paths !== undefined) {
                const ap = artifactPaths(args.artifact_paths);
                if (!ap.ok) return fail('jobs', 'INVALID_ARGS', ap.error);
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
                await jsonReq(FLOW_ACTIVITIES_PATH, key, 'POST', payload, idempotencyKey),
                'jobs',
              );
            }

            default:
              return fail('jobs', 'INVALID_ARGS', noVerb('jobs', sub, JOBS_VERBS, JOBS_MEANT));
          }
        }

        case 'schedule': {
          const sub = (nonEmpty(args.subaction) ?? 'list').toLowerCase();
          if (sub === 'list') return envelope(await jsonReq(FLOW_SCHEDULES_PATH, key), 'schedule');
          if (sub === 'create') {
            if (!args.body || typeof args.body !== 'object' || Array.isArray(args.body)) {
              return fail('schedule', 'INVALID_ARGS', 'body object required for schedule create');
            }
            const body: Record<string, unknown> = { ...args.body };
            // `queue:<machine>.<class>`: a name in the machine slot becomes the device id.
            const q = typeof body.taskQueue === 'string' ? /^queue:([^.]+(?:\.local)?)\.(p[1-4])$/i.exec(body.taskQueue) : null;
            if (q) {
              const m = await machineId(q[1], key);
              if (!m.ok) return fail('schedule', 'INVALID_ARGS', m.error);
              body.taskQueue = `queue:${m.value}.${q[2]}`;
            }
            return envelope(await jsonReq(FLOW_SCHEDULES_PATH, key, 'POST', body, idempotencyKey), 'schedule');
          }
          if (!SCHEDULE_VERBS.includes(sub)) {
            return fail('schedule', 'INVALID_ARGS', noVerb('schedule', sub, SCHEDULE_VERBS, SCHEDULE_MEANT));
          }
          const scheduleId = nonEmpty(args.id);
          if (!scheduleId) return fail('schedule', 'INVALID_ARGS', `id required for schedule ${sub}`);
          const path = `${FLOW_SCHEDULES_PATH}/${encodeURIComponent(scheduleId)}`;
          switch (sub) {
            case 'describe':
              return envelope(await jsonReq(path, key), 'schedule');
            case 'delete':
              return envelope(await jsonReq(path, key, 'DELETE', undefined, idempotencyKey), 'schedule');
            case 'resume':
              return envelope(await jsonReq(`${path}/unpause`, key, 'POST', {}, idempotencyKey), 'schedule');
            case 'pause':
              return envelope(await jsonReq(`${path}/pause`, key, 'POST', { note: nonEmpty(args.reason) ?? '' }, idempotencyKey), 'schedule');
            default:
              return envelope(
                await jsonReq(`${path}/trigger`, key, 'POST', { requestId: idempotencyKey ?? nextGpuJobId() }, idempotencyKey),
                'schedule',
              );
          }
        }

        case 'dispatch': {
          const sub = nonEmpty(args.subaction);
          if (sub) {
            const hint = sub.toLowerCase() === 'cancel' ? '; use the `cancel` action' : '';
            return fail('dispatch', 'INVALID_ARGS', `dispatch: no verb \`${sub}\`${hint}. Dispatch takes no subaction`);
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
          return fail(action, 'INVALID_ARGS', noVerb('research', action, ACTIONS, RESEARCH_MEANT));
      }
    } catch (e: any) {
      const code = e instanceof SignedOut ? 'SIGNED_OUT' : e instanceof RunCredentialError ? 'NO_API_KEY' : 'UPSTREAM';
      return fail(action, code, e?.message || String(e));
    }
  },
};

export const researchTools: Tool[] = [researchTool];
