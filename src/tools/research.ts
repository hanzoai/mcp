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
 *   queue          GET/POST /v1/workflow/namespaces/{gpu-jobs|fleet}/{activities|schedules}
 *   lineage        GET  /v1/research/evidence/:id/dependents | /v1/research/experiments[/:id]/versions
 *   evaluations    GET/POST /v1/research/evaluations | GET /v1/research/compare
 *   replicate      POST /v1/research/claims/:id/replicate | GET/POST /v1/research/claims
 *   evidence       GET/POST /v1/research/evidence[/:id]
 *   release_status GET  /v1/research/{decisions|commitments|standard}
 */

import { Tool, ToolResult } from '../types/index.js';
import { applyHanzoOrgHeader, hanzoFetch, NO_KEY, resolveHanzoToken, SignedOut } from './hanzo-auth.js';

const GPU_ACTIVITIES_PATH = '/v1/workflow/namespaces/gpu-jobs/activities';
const FLEET_ACTIVITIES_PATH = '/v1/workflow/namespaces/fleet/activities';
const GPU_SCHEDULES_PATH = '/v1/workflow/namespaces/gpu-jobs/schedules';
const VALID_GPU_CLASSES = new Set(['p1', 'p2', 'p3', 'p4']);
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
  'start',
  'status',
  'ledger',
  'artifacts',
  'search',
  'compare',
  'queue',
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

function token(): string {
  return resolveHanzoToken();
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

function extractRunId(resp: unknown, activityId: string): string | undefined {
  const r = resp as any;
  const items = Array.isArray(r?.activities)
    ? r.activities
    : Array.isArray(r?.data?.activities)
      ? r.data.activities
      : Array.isArray(r)
        ? r
        : undefined;
  if (!items) return undefined;
  for (const item of items) {
    if (!item || typeof item !== 'object') continue;
    const matched =
      item.activityId === activityId ||
      item.activity_id === activityId ||
      item.id === activityId;
    if (matched) {
      const runId = nonEmpty(item.runId) ?? nonEmpty(item.run_id);
      if (runId) return runId;
    }
  }
  return undefined;
}

async function resolveGpuRunId(id: string, explicitRunId: string | undefined, key: string): Promise<string> {
  if (explicitRunId) return explicitRunId;
  const list = await jsonReq(GPU_ACTIVITIES_PATH, key);
  return extractRunId(list, id) ?? id;
}

async function jsonReq(
  path: string,
  key: string,
  method = 'GET',
  body?: unknown,
  idempotencyKey?: string,
): Promise<unknown> {
  const headers: Record<string, string> = applyHanzoOrgHeader({
    'Content-Type': 'application/json',
    Accept: 'application/json',
    Authorization: `Bearer ${key}`,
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
    'Hanzo Science & Research tool (/v1/research evidence & Model Zoo plane + /v1/workflow fleet GPU queue + /v1/ask deep cited synthesis): ' +
    'studies, runs, start, status, ledger, artifacts, search, candidates, compare, queue, lineage, evaluations, replicate, evidence, release_status.',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...ACTIONS],
        default: 'search',
        description:
          'Research action: studies | runs | start | status | ledger | artifacts | search | compare | queue | candidates | lineage | evaluations | replicate | evidence | release_status',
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
        description: 'Target kind for start/artifacts/lineage/release_status/queue submit (study, experiment, run, snapshot, report, evidence, decisions, commitments, standard; queue submit activity type, default hanzod.run)',
      },
      idempotency_key: { type: 'string', description: 'Idempotency key header for mutating Research API requests' },
      target: { type: 'string', description: 'Target GPU node name or "any" (action=queue, subaction=submit -> queue:<target>.<class>)' },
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
      study_id: { type: 'string', description: 'Optional study ID linked to a GPU job' },
      sync_cloud: { type: 'boolean', description: 'Whether the GPU job should sync outputs/evidence to Hanzo Cloud' },
      reason: { type: 'string', description: 'Cancellation reason (action=queue, subaction=cancel)' },
      cursor: { type: 'string', description: 'Pagination cursor (action=queue, subaction=ls/fleet)' },
      page_size: { type: 'integer', description: 'Pagination page size (action=queue, subaction=ls/fleet)' },
      body: { type: 'object', description: 'Payload for write actions (start, ledger, candidates, evaluations, replicate, evidence, queue)' },
    },
  },
  handler: async (args: any = {}): Promise<ToolResult> => {
    const action = String(args.action || 'search').trim().toLowerCase();
    const key = token();
    if (!key) {
      return fail(action, 'NO_API_KEY', NO_KEY);
    }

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

        case 'runs':
          return envelope(await jsonReq(`/v1/research/runs${qstr}`, key), 'runs');

        case 'status': {
          const targetId = String(args.id ?? args.run_id ?? '').trim();
          if (!targetId) return fail('status', 'INVALID_ARGS', 'id required');
          return envelope(await jsonReq(`/v1/research/runs${qs({ id: targetId, project: args.project })}`, key), 'status');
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
          const pageSizeRaw = args.page_size ?? args.pageSize ?? args.limit;
          const listQs = qs({
            cursor: args.cursor,
            pageSize: pageSizeRaw !== undefined && pageSizeRaw !== null ? String(pageSizeRaw) : undefined,
          });

          switch (sub) {
            case 'ls':
            case 'list':
              return envelope(await jsonReq(`${GPU_ACTIVITIES_PATH}${listQs}`, key), 'queue');

            case 'fleet':
            case 'workers':
              return envelope(await jsonReq(`${FLEET_ACTIVITIES_PATH}${listQs}`, key), 'queue');

            case 'get':
            case 'status': {
              const targetId = nonEmpty(args.id);
              if (!targetId) return fail('queue', 'INVALID_ARGS', 'id required for queue get');
              const runId = await resolveGpuRunId(
                targetId,
                nonEmpty(args.run_id) ?? nonEmpty(args.runId),
                key,
              );
              return envelope(
                await jsonReq(
                  `${GPU_ACTIVITIES_PATH}/${encodeURIComponent(targetId)}/${encodeURIComponent(runId)}`,
                  key,
                ),
                'queue',
              );
            }

            case 'cancel': {
              const targetId = nonEmpty(args.id);
              if (!targetId) return fail('queue', 'INVALID_ARGS', 'id required for queue cancel');
              const runId = await resolveGpuRunId(
                targetId,
                nonEmpty(args.run_id) ?? nonEmpty(args.runId),
                key,
              );
              const reason = nonEmpty(args.reason) ?? nonEmpty(args.body?.reason) ?? 'cancelled via mcp';
              return envelope(
                await jsonReq(
                  `${GPU_ACTIVITIES_PATH}/${encodeURIComponent(targetId)}/${encodeURIComponent(runId)}/cancel`,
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
      return fail(action, e instanceof SignedOut ? 'SIGNED_OUT' : 'UPSTREAM', e?.message || String(e));
    }
  },
};

export const researchTools: Tool[] = [researchTool];
