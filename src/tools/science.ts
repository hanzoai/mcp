/**
 * science — the one tool for Hanzo's Science stack (HIP-0300 / HIP-1403).
 * Mirrors rust/src/tools/science_tool.rs.
 *
 * Every build, test, benchmark, eval, training and model run starts at
 * POST /v1/science/runs; cloud names the machine and says why a run waits.
 *   run          POST /v1/science/runs
 *   record       POST /v1/science/runs, without dispatch: a finished run
 *   start        POST /v1/research/experiments
 *   live         GET  /v1/research/scientists/live, machines and runs
 *   scientists   GET  /v1/research/runs, grouped by declared scientist
 *   runs         GET  /v1/science/runs
 *   status       GET  /v1/science/runs/{run_id}
 *   cancel       POST /v1/science/runs/{run_id}/cancel
 *   machines     GET  /v1/science/machines
 *   studies      GET/POST /v1/science/studies
 *   hypotheses   GET/POST /v1/science/hypotheses
 *   ledger       GET/POST /v1/research/evidence
 *   artifacts    GET/POST /v1/research/artifacts
 *   candidates   GET/POST /v1/research/candidates
 *   compare      GET  /v1/research/compare
 *   correlate    GET  /v1/research/correlate
 *   evidence     GET/POST /v1/research/evidence[/{id}]
 *   evaluations  GET/POST /v1/research/evaluations
 *   lineage      GET  /v1/research/{experiments/.../versions, evidence/{id}/dependents}
 *   replicate    GET/POST /v1/research/claims[/{id}/replicate]
 *   release_status  GET /v1/research/{decisions, commitments, standard}
 */

import { Tool, ToolResult } from '../types/index.js';
import { applyHanzoOrgHeader, hanzoFetch, requireHanzoToken, SignedOut } from './hanzo-auth.js';

const RUNS_PATH = '/v1/science/runs';
const MACHINES_PATH = '/v1/science/machines';
const STUDIES_PATH = '/v1/science/studies';
const HYPOTHESES_PATH = '/v1/science/hypotheses';
const LIVE_PATH = '/v1/research/scientists/live';
const EVIDENCE_PATH = '/v1/research/evidence';
const EXPERIMENTS_PATH = '/v1/research/experiments';
const EVALUATIONS_PATH = '/v1/research/evaluations';
const CLAIMS_PATH = '/v1/research/claims';

export const SCIENCE_ACTIONS = [
  'run',
  'record',
  'start',
  'runs',
  'status',
  'cancel',
  'machines',
  'live',
  'scientists',
  'studies',
  'hypotheses',
  'ledger',
  'evidence',
  'artifacts',
  'candidates',
  'compare',
  'correlate',
  'evaluations',
  'lineage',
  'replicate',
  'release_status',
] as const;

const KINDS = ['build', 'test', 'bench', 'eval', 'train', 'serve'];

/** Words the `research` tool or another surface used, and the action that does it now. */
const MEANT: Record<string, string> = {
  jobs: 'use `runs` to list, `run` to start, `cancel` to stop',
  queue: 'use `runs`',
  dispatch: 'use `run`',
  submit: 'use `run`',
  schedule: 'use `run`',
  who: 'use `live`',
  fleet: 'use `machines`',
  workers: 'use `machines`',
  get: 'use `status`',
  show: 'use `status`',
  watch: 'use `status`',
  list: 'use `runs`',
  study: 'use `studies`',
  hypothesis: 'use `hypotheses`',
  artifact: 'use `artifacts`',
  candidate: 'use `candidates`',
  leaderboard: 'use `correlate`',
  compare_agents: 'use `correlate`',
  search: 'use the `research` tool',
};

const CANDIDATES_VERBS = ['list', 'frontier', 'create', 'qualify', 'retract'];
const CANDIDATES_MEANT: Record<string, string> = { ls: 'use `list`', propose: 'use `create`' };

/** Where an action word sent to the `research` tool lives, in a few words. */
export function moved(word: string): string {
  if ((SCIENCE_ACTIONS as readonly string[]).includes(word)) return `\`${word}\` is an action of the \`science\` tool`;
  return Object.hasOwn(MEANT, word)
    ? `\`${word}\` moved to the \`science\` tool: ${MEANT[word]}`
    : 'actions are on the `science` tool';
}

/** The one-line refusal of a word that is no verb: the verb it was meant to be, then every verb. */
function noVerb(group: string, word: string, verbs: readonly string[], meant: Record<string, string>): string {
  const hint = Object.hasOwn(meant, word) ? `; ${meant[word]}` : '';
  return `${group}: no verb \`${word}\`${hint}. Verbs: ${verbs.join(', ')}`;
}

export function apiBase(): string {
  const raw =
    process.env.RESEARCH_BASE ||
    process.env.HANZO_API_BASE ||
    process.env.HANZO_API_URL ||
    process.env.HANZO_CLOUD_API ||
    process.env.API_URL ||
    'https://api.hanzo.ai';
  return raw.trim().replace(/\/+$/, '').replace(/\/v1$/, '');
}

function qs(params: Record<string, unknown>): string {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== '') p.set(k, String(v));
  }
  const s = p.toString();
  return s ? `?${s}` : '';
}

function envelope(data: unknown, action: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: true, data, error: null, meta: { tool: 'science', action } }, null, 2) }],
  };
}

function fail(action: string, code: string, message: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: false, data: null, error: { code, message }, meta: { tool: 'science', action } }, null, 2) }],
    isError: true,
  };
}

function nonEmpty(v: unknown): string | undefined {
  if (typeof v !== 'string') return undefined;
  const s = v.trim();
  return s ? s : undefined;
}

function isObject(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

const LIST_KEYS = ['runs', 'studies', 'hypotheses', 'machines', 'evidence', 'items', 'data'];

/** At most `limit` rows of the answer's list, and of the ledger page cloud wraps in `upstream` beside it. */
function applyLimit(body: any, limit: number | undefined): any {
  if (limit === undefined) return body;
  if (Array.isArray(body)) return body.slice(0, limit);
  if (!isObject(body)) return body;
  const out: Record<string, unknown> = { ...body };
  if ('upstream' in out) out.upstream = applyLimit(out.upstream, limit);
  const key = LIST_KEYS.find((k) => Array.isArray(out[k]));
  if (key) out[key] = (out[key] as unknown[]).slice(0, limit);
  else if (isObject(out.data)) out.data = applyLimit(out.data, limit);
  return out;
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
): Promise<any> {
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

/** The run id as one path segment; `.` and `..` are not ids. */
function runId(args: any): { id: string } | { error: string } {
  const id = nonEmpty(args.id) ?? nonEmpty(args.run_id);
  if (!id) return { error: 'id required' };
  if (!/^[A-Za-z0-9._:-]+$/.test(id) || /^\.+$/.test(id)) return { error: `invalid run id "${id}"` };
  return { id };
}

/**
 * The body POST /v1/science/runs takes: `body`, overlaid with the named arguments. `dispatch` is the
 * action's to say: `run` queues a command, `record` files a finished one.
 */
function runPayload(args: any, dispatch: boolean): { run: Record<string, unknown> } | { error: string } {
  if (args.body !== undefined && !isObject(args.body)) return { error: 'body must be an object' };
  const run: Record<string, unknown> = { ...(args.body ?? {}) };
  const text: Array<[string, unknown]> = [
    ['kind', args.kind],
    ['command', args.command],
    ['target', args.target],
    ['required_backend', args.required_backend],
    ['repo', args.repo],
    ['ref', args.ref],
    ['study_id', args.study_id],
    ['benchmark_id', args.benchmark],
    ['candidate_id', args.candidate_id],
    ['hypothesis_id', args.hypothesis_id],
    ['run_id', args.run_id],
    ['system', args.system],
    ['idempotency_key', args.idempotency_key],
    ['agent_model', args.agent_model],
    ['agent_harness', args.agent_harness],
    ['mcp_client', args.mcp_client],
    ['experiment_group', args.experiment_group],
  ];
  for (const [field, value] of text) {
    const s = nonEmpty(value);
    if (s) run[field] = s;
  }
  for (const field of ['memory_gb', 'timeout_seconds', 'artifact_paths']) {
    if (args[field] !== undefined) run[field] = args[field];
  }
  if (!dispatch) {
    const study = nonEmpty(args.study);
    if (study && run.study_id === undefined) run.study_id = study;
    const completion = nonEmpty(args.completion);
    if (completion) run.completion = completion;
    delete run.dispatch;
    return { run };
  }
  if (!KINDS.includes(run.kind as string)) return { error: `kind must be one of: ${KINDS.join(', ')}` };
  if (!nonEmpty(run.command)) return { error: 'command required' };
  for (const field of ['memory_gb', 'timeout_seconds']) {
    const n = run[field];
    if (n !== undefined && !(Number.isInteger(n) && (n as number) > 0)) {
      return { error: `${field} must be a positive integer` };
    }
  }
  run.dispatch = true;
  return { run };
}

/** One path segment out of an id; `.` and `..` are not ids. */
function segment(id: string): string | undefined {
  return /^\.+$/.test(id) ? undefined : encodeURIComponent(id);
}

let experimentSeq = 0;

/** The envelope POST /v1/research/experiments takes, each trial given an id when it has none. */
function experimentPayload(args: any): { payload: Record<string, unknown> } | { error: string } {
  const kind = nonEmpty(args.kind)?.toLowerCase();
  if (kind === 'study') return { error: 'start registers an experiment; use `studies`' };
  if (kind && kind !== 'experiment') return { error: 'start registers an experiment; use `run` or `record`' };
  if (!isObject(args.body)) return { error: 'body object required: the experiment' };
  const stamp = (trial: Record<string, unknown>): Record<string, unknown> => {
    const out = { ...trial };
    for (const field of ['agent_model', 'agent_harness', 'mcp_client', 'experiment_group']) {
      const s = nonEmpty(args[field]);
      if (s && !nonEmpty(out[field])) out[field] = s;
    }
    if (!nonEmpty(out.id)) out.id = `${nonEmpty(out.task) ?? 'exp'}-${Date.now()}-${experimentSeq++}`;
    return out;
  };
  const body: Record<string, unknown> = args.body;
  if (body.experiments !== undefined) {
    const trials = body.experiments;
    if (!Array.isArray(trials) || trials.length === 0 || !trials.every(isObject)) {
      return { error: 'experiments must be a list of trials' };
    }
    return { payload: { ...body, experiments: trials.map(stamp) } };
  }
  if (!['subject', 'kind', 'id'].some((k) => k in body)) return { error: 'expected id or experiments' };
  return { payload: { experiments: [stamp(body)], attempts: [] } };
}

/** The list under the first of `keys`, or the body when it is the list. */
function rows(body: any, keys: string[]): any[] {
  if (Array.isArray(body)) return body;
  for (const k of keys) if (Array.isArray(body?.[k])) return body[k];
  return [];
}

/** One scientist per harness and model seen in `runs`. */
function inferScientists(runs: any[]): Array<Record<string, unknown>> {
  const seen = new Map<string, Record<string, unknown>>();
  for (const run of runs) {
    const harness = nonEmpty(run?.agent_harness) ?? null;
    const model = nonEmpty(run?.agent_model) ?? null;
    if (!harness && !model) continue;
    const key = `${harness}|${model}`;
    if (!seen.has(key)) seen.set(key, { harness, model, study: run.study ?? null, benchmark: run.benchmark ?? null });
  }
  return [...seen.values()];
}

/** Who is working, on which machine, on what. Runs infer the scientists while cloud has no live route. */
async function live(args: any, key: string, limit: number | undefined): Promise<ToolResult> {
  const scope = { project: args.project, limit };
  const degraded: Array<{ source: string; error: string }> = [];
  const read = async (source: string, query: string): Promise<any> => {
    try {
      return await jsonReq(`${source}${query}`, key);
    } catch (e: any) {
      if (e instanceof SignedOut || e instanceof RunCredentialError) throw e;
      const message = e?.message || String(e);
      if (!(source === LIVE_PATH && message.startsWith('404'))) degraded.push({ source, error: message });
      return undefined;
    }
  };
  const [who, fleet, queued] = await Promise.all([
    read(LIVE_PATH, qs({ ...scope, study: nonEmpty(args.study) ?? nonEmpty(args.study_id) })),
    read(MACHINES_PATH, ''),
    read(RUNS_PATH, qs(scope)),
  ]);
  if (who === undefined && fleet === undefined && queued === undefined) {
    return fail('live', 'UPSTREAM', `all live sources unavailable: ${JSON.stringify(degraded)}`);
  }
  const machines = rows(fleet, ['machines', 'data']);
  const recent = rows(queued?.upstream, ['data', 'runs']);
  return envelope(
    {
      source: who === undefined ? 'runs' : 'live',
      scientists: who === undefined ? inferScientists(recent) : rows(who, ['scientists', 'agents', 'data']),
      machines: { online: machines.filter((m) => m?.online === true).length, total: machines.length, data: machines },
      runs: rows(queued, ['runs']),
      recent_runs: recent,
      ...(degraded.length ? { degraded } : {}),
    },
    'live',
  );
}

const DECLARED = [
  'agent_id',
  'model',
  'model_revision',
  'harness',
  'harness_revision',
  'mcp_version',
  'protocol',
  'trial',
];

/**
 * Group the runs of one study and benchmark by the scientist that declared them.
 * Declarations are not attestations, and an incomplete one is never pooled.
 */
function report(body: any, study: string, benchmark: string): Record<string, unknown> | string {
  const data: any[] | undefined = Array.isArray(body?.data) ? body.data : body?.total === 0 ? [] : undefined;
  if (!data) return 'missing runs';
  if (body.total !== data.length) return 'incomplete runs page';
  const groups = new Map<string, { key: Record<string, unknown>; attempts: unknown[] }>();
  const unattributed: unknown[] = [];
  for (const row of data.filter((r) => r.study === study && r.benchmark === benchmark)) {
    let who: any = {};
    try {
      who = JSON.parse(row.by ?? '') ?? {};
    } catch {
      who = {};
    }
    // Legacy runs can be reviewed but must not be pooled with declared efforts.
    const key: Record<string, unknown> = { reasoning_effort: nonEmpty(who.reasoning_effort) ?? 'unknown' };
    let incomplete = who.schema !== 'scientist/v1';
    for (const field of DECLARED) {
      const s = nonEmpty(who[field]);
      incomplete ||= !s || s.toLowerCase() === 'unknown';
      key[field] = who[field] ?? null;
    }
    if (incomplete) {
      unattributed.push(row.id ?? null);
      continue;
    }
    for (const field of ['study', 'benchmark', 'project', 'split', 'system', 'version', 'candidate', 'dataset_digest', 'prompt_digest']) {
      key[field] = row[field] ?? null;
    }
    const name = JSON.stringify(key);
    const group = groups.get(name) ?? { key, attempts: [] };
    group.attempts.push({
      id: row.id,
      attempt: who.attempt ?? null,
      completion: row.completion,
      measures: row.measures,
      worker: who.worker ?? null,
    });
    groups.set(name, group);
  }
  return {
    scope: 'observed_only',
    identity: 'declared',
    ranking: false,
    groups: [...groups.values()],
    unattributed_run_ids: unattributed,
  };
}

const text = (description: string) => ({ type: 'string', description });
const whole = (description: string) => ({ type: 'integer', minimum: 1, description });

export const scienceTool: Tool = {
  name: 'science',
  description:
    'Hanzo Science: run every build, test, benchmark, eval, training and model serve on the fleet (a waiting run says why), record finished runs, see who is working, and read or write studies, experiments, hypotheses, evidence, evaluations, claims, artifacts, candidates and release decisions.',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...SCIENCE_ACTIONS],
        default: 'runs',
        description:
          'run (start a build, test, bench, eval, train or serve), record (file a finished bench, eval or train), start (register an experiment), runs, status, cancel, machines, live, scientists, studies, hypotheses, ledger, evidence, artifacts, candidates, compare, correlate, evaluations, lineage, replicate, release_status',
      },
      subaction: text('candidates: list (default), frontier, create, qualify, retract'),
      id: text('Run id (status, cancel), or a study, hypothesis, candidate, evidence, experiment, claim or artifact run id'),
      run_id: text('Run id; on run, the id to record under'),
      kind: text('run: build, test, bench, eval, train or serve. record: bench, eval, train, dataset or neural_edit. runs: filter. artifacts: artifact kind. lineage: experiment or evidence. release_status: decisions (default), commitments, standard'),
      command: text('run: the command to execute'),
      target: text('run: device id or machine name; cloud resolves it'),
      required_backend: text('run: CPU, CUDA, NVFP4, METAL, ROCM or VULKAN'),
      memory_gb: whole('run: memory needed, whole GiB'),
      timeout_seconds: whole('run: longest execution'),
      artifact_paths: { type: 'array', items: { type: 'string' }, description: 'run: workspace files kept as artifacts' },
      repo: text('run: repository'),
      ref: text('run: branch, tag or commit'),
      study_id: text('run: study it belongs to'),
      benchmark: text('Benchmark id (needed to run a bench or eval; filters runs, ledger, candidates)'),
      candidate_id: text('run: model candidate measured'),
      hypothesis_id: text('run: pre-registered hypothesis it tests'),
      idempotency_key: text('Makes a repeated write one write'),
      reason: text('cancel: why'),
      system: text('System under test'),
      study: text('Filter by study'),
      completion: { type: 'string', enum: ['complete', 'partial', 'inconsistent', 'unknown'] },
      project: text('Project sub-scope'),
      agent_model: text('Model that did the work; a filter on reads'),
      agent_harness: text('Harness that did the work; a filter on reads'),
      mcp_client: text('MCP client identity'),
      experiment_group: text('Group tying head-to-head runs together'),
      baseline_model: text('correlate: baseline agent_model'),
      baseline_harness: text('correlate: baseline agent_harness'),
      metric: text('correlate: metric to rank by'),
      category: text('correlate: measure category'),
      source: { type: 'string', enum: ['all', 'runs', 'experiments'], description: 'correlate: record source' },
      family: text('candidates: model family'),
      frontier: { type: 'boolean', description: 'candidates: the frontier only' },
      baseline: text('compare: baseline run id'),
      candidate: text('compare: candidate run id'),
      sha256: text('artifacts: content address to read'),
      content_b64: text('artifacts: bytes to upload, base64'),
      limit: whole('Most items to return'),
      body: { type: 'object', description: 'run, record: further fields. start: the experiment. studies, hypotheses, ledger, evidence, candidates, evaluations, replicate: the record to write' },
    },
  },
  handler: async (args: any = {}): Promise<ToolResult> => {
    const action = (nonEmpty(args.action) ?? 'runs').toLowerCase();
    const auth = requireHanzoToken();
    if (!auth.ok) return fail(action, 'NO_API_KEY', auth.error);
    const key = auth.token;

    const limit: number | undefined = args.limit;
    if (limit !== undefined && !(Number.isInteger(limit) && limit > 0)) {
      return fail(action, 'INVALID_ARGS', 'limit must be >= 1');
    }
    const idem = nonEmpty(args.idempotency_key);
    const filters = {
      id: args.id,
      benchmark: args.benchmark,
      system: args.system,
      completion: args.completion,
      project: args.project,
      agent_model: args.agent_model,
      agent_harness: args.agent_harness,
      mcp_client: args.mcp_client,
      experiment_group: args.experiment_group,
      study: nonEmpty(args.study) ?? nonEmpty(args.study_id),
    };

    const one = async (path: string, id: string, tail: string): Promise<ToolResult> => {
      const part = segment(id);
      if (!part) return fail(action, 'INVALID_ARGS', `invalid id "${id}"`);
      return envelope(await jsonReq(`${path}/${part}${tail}${qs({ project: args.project })}`, key), action);
    };
    const list = async (path: string): Promise<ToolResult> =>
      envelope(applyLimit(await jsonReq(`${path}${qs({ ...filters, limit })}`, key), limit), action);
    /** A research record set: a `body` writes one, without it they are listed. */
    const records = async (path: string): Promise<ToolResult> =>
      args.body ? envelope(await jsonReq(path, key, 'POST', args.body, idem), action) : list(path);

    try {
      switch (action) {
        case 'run':
        case 'record': {
          const p = runPayload(args, action === 'run');
          if ('error' in p) return fail(action, 'INVALID_ARGS', p.error);
          return envelope(await jsonReq(RUNS_PATH, key, 'POST', p.run, nonEmpty(p.run.idempotency_key)), action);
        }

        case 'start': {
          const p = experimentPayload(args);
          if ('error' in p) return fail('start', 'INVALID_ARGS', p.error);
          return envelope(await jsonReq(EXPERIMENTS_PATH, key, 'POST', p.payload, idem), 'start');
        }

        case 'live':
          return await live(args, key, limit);

        case 'scientists': {
          const study = nonEmpty(args.study_id) ?? nonEmpty(args.study);
          const benchmark = nonEmpty(args.benchmark);
          if (!study || !benchmark) {
            return fail('scientists', 'INVALID_ARGS', 'study_id and benchmark required (who is working now is `live`)');
          }
          const out = report(
            await jsonReq(`/v1/research/runs${qs({ benchmark, project: args.project })}`, key),
            study,
            benchmark,
          );
          return typeof out === 'string' ? fail('scientists', 'INCOMPLETE', out) : envelope(out, 'scientists');
        }

        case 'ledger':
          return await records(EVIDENCE_PATH);

        case 'evidence': {
          const id = nonEmpty(args.id);
          return id && !args.body ? await one(EVIDENCE_PATH, id, '') : await records(EVIDENCE_PATH);
        }

        case 'evaluations':
          return await records(EVALUATIONS_PATH);

        case 'lineage': {
          const id = nonEmpty(args.id);
          if (nonEmpty(args.kind)?.toLowerCase() === 'experiment') {
            return id
              ? await one(EXPERIMENTS_PATH, id, '/versions')
              : await list(`${EXPERIMENTS_PATH}/versions`);
          }
          if (!id) return fail('lineage', 'INVALID_ARGS', 'id required for evidence lineage (or set kind="experiment")');
          return await one(EVIDENCE_PATH, id, '/dependents');
        }

        case 'replicate': {
          const id = nonEmpty(args.id);
          if (!id) return await records(CLAIMS_PATH);
          const part = segment(id);
          if (!part) return fail('replicate', 'INVALID_ARGS', `invalid id "${id}"`);
          return envelope(
            await jsonReq(`${CLAIMS_PATH}/${part}/replicate`, key, 'POST', args.body ?? {}, idem),
            'replicate',
          );
        }

        case 'release_status': {
          const set = nonEmpty(args.kind)?.toLowerCase();
          const name = set === 'commitments' || set === 'standard' ? set : 'decisions';
          return await list(`/v1/research/${name}`);
        }

        case 'runs': {
          const q = qs({ ...filters, candidate: args.candidate_id, kind: args.kind, limit });
          return envelope(applyLimit(await jsonReq(`${RUNS_PATH}${q}`, key), limit), 'runs');
        }

        case 'status': {
          const r = runId(args);
          if ('error' in r) return fail('status', 'INVALID_ARGS', r.error);
          return envelope(await jsonReq(`${RUNS_PATH}/${encodeURIComponent(r.id)}`, key), 'status');
        }

        case 'cancel': {
          const r = runId(args);
          if ('error' in r) return fail('cancel', 'INVALID_ARGS', r.error);
          const reason = nonEmpty(args.reason);
          return envelope(
            await jsonReq(`${RUNS_PATH}/${encodeURIComponent(r.id)}/cancel`, key, 'POST', reason ? { reason } : {}, idem),
            'cancel',
          );
        }

        case 'machines': {
          const raw = await jsonReq(MACHINES_PATH, key);
          const rows: unknown[] = Array.isArray(raw) ? raw : (raw?.machines ?? raw?.data ?? []);
          const data = limit === undefined ? rows : rows.slice(0, limit);
          return envelope({ count: data.length, data }, 'machines');
        }

        case 'studies':
        case 'hypotheses': {
          const path = action === 'studies' ? STUDIES_PATH : HYPOTHESES_PATH;
          if (args.body) return envelope(await jsonReq(path, key, 'POST', args.body, idem), action);
          return envelope(applyLimit(await jsonReq(`${path}${qs({ id: args.id })}`, key), limit), action);
        }

        case 'artifacts': {
          if (args.content_b64) {
            const upload = {
              content: args.content_b64,
              kind: args.kind || 'report',
              run_id: args.run_id || args.id || 'standalone',
            };
            return envelope(await jsonReq('/v1/research/artifacts', key, 'POST', upload, idem), 'artifacts');
          }
          if (args.sha256) {
            return envelope(await jsonReq(`/v1/research/artifacts/${encodeURIComponent(args.sha256)}`, key), 'artifacts');
          }
          const q = qs({ run: nonEmpty(args.run_id) ?? nonEmpty(args.id), project: args.project });
          return envelope(applyLimit(await jsonReq(`/v1/research/artifacts${q}`, key), limit), 'artifacts');
        }

        case 'candidates': {
          const sub = (nonEmpty(args.subaction) ?? '').toLowerCase();
          const scope = {
            project: args.project,
            family: args.family,
            benchmark: args.benchmark,
            system: args.system,
          };
          const base = '/v1/research/candidates';
          switch (sub) {
            case '':
            case 'list': {
              if (sub === '' && args.body) {
                return envelope(await jsonReq(base, key, 'POST', args.body, idem), 'candidates');
              }
              const path = args.frontier ? `${base}/frontier` : base;
              return envelope(await jsonReq(`${path}${qs({ ...scope, id: args.id })}`, key), 'candidates');
            }

            case 'frontier':
              return envelope(await jsonReq(`${base}/frontier${qs(scope)}`, key), 'candidates');

            case 'create': {
              if (!isObject(args.body)) {
                return fail('candidates', 'INVALID_ARGS', 'body object required for candidates create');
              }
              return envelope(await jsonReq(base, key, 'POST', args.body, idem), 'candidates');
            }

            case 'qualify':
            case 'retract': {
              const id = nonEmpty(args.id);
              if (!id) return fail('candidates', 'INVALID_ARGS', `id required for candidates ${sub}`);
              return envelope(
                await jsonReq(`${base}/${encodeURIComponent(id)}/${sub}`, key, 'POST', args.body ?? {}, idem),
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
          if (!a || !b) return fail('compare', 'INVALID_ARGS', 'baseline and candidate required for compare');
          return envelope(await jsonReq(`/v1/research/compare${qs({ a, b, project: args.project })}`, key), 'compare');
        }

        case 'correlate': {
          const q = qs({
            project: args.project,
            experiment_group: args.experiment_group,
            benchmark: args.benchmark,
            study: filters.study,
            metric: args.metric,
            category: args.category,
            agent_model: args.agent_model,
            agent_harness: args.agent_harness,
            mcp_client: args.mcp_client,
            completion: args.completion,
            baseline_model: args.baseline_model,
            baseline_harness: args.baseline_harness,
            source: args.source,
          });
          return envelope(await jsonReq(`/v1/research/correlate${q}`, key), 'correlate');
        }

        default:
          return fail(action, 'INVALID_ARGS', noVerb('science', action, SCIENCE_ACTIONS, MEANT));
      }
    } catch (e: any) {
      const code = e instanceof SignedOut ? 'SIGNED_OUT' : e instanceof RunCredentialError ? 'NO_API_KEY' : 'UPSTREAM';
      return fail(action, code, e?.message || String(e));
    }
  },
};

export const scienceTools: Tool[] = [scienceTool];
