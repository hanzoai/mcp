/** Research operations within the single Zoo tool. The server owns scoring,
 * evidence verification, release decisions and IAM scope. */
import fields from '../../rust/schema/zoo-research.json';

function httpToWsBase(base: string): string {
  if (/^https:\/\//i.test(base)) return `wss://${base.slice('https://'.length)}`;
  if (/^http:\/\//i.test(base)) return `ws://${base.slice('http://'.length)}`;
  return base;
}

// Discovery only. Private event subscriptions require separate IAM authorization.
export function dashboardLinks(apiBase: string, org: string) {
  const base = apiBase.replace(/\/+$/, '');
  return {
    dashboard_url: base === 'https://api.hanzo.ai' ? 'https://zen-zoo.hanzo.app' : `${base}/v1/zoo/dashboard`,
    stream_url: `${base}/v1/zoo/stream`,
    realtime: {
      protocol: 'zap',
      endpoint: `${base}/v1/zap`,
      ws_endpoint: `${httpToWsBase(base)}/v1/ws`,
      subjects: { public: `t-${org}-zoo.public`, private: `t-${org}-zoo.private` },
    },
  };
}

export const RESEARCH_ACTIONS = [
  'status',
  'portfolio',
  'compare',
  'lineage',
  'artifacts',
  'hypotheses',
  'experiments',
  'evaluations',
  'benchmarks',
  'leaderboard',
  'pareto',
  'gates',
  'receipts',
  'optimizations',
  'releases',
  'verify',
  'papers',
  'claims',
  'replications',
  'contributions',
  'challenges',
  'rewards',
  'fleet',
  'network',
  'verifications',
  'revisions',
  'add_revision',
] as const;
export type ResearchAction = (typeof RESEARCH_ACTIONS)[number];
export const RESEARCH_FIELDS = fields;

export type ZooRequest = {
  method: 'GET' | 'POST';
  path: string;
  query: Record<string, string | number | boolean | undefined>;
  body?: Record<string, string>;
};

type Args = Record<string, unknown>;

// Registry discovery and HTML can both answer 200 at the API root.
export function isGeneration(id: string): boolean {
  return /^zen[1-9][0-9]*$/i.test(id.trim());
}

export function validAgent(v: unknown): boolean {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return false;
  const row = v as Args;
  return row.source === 'declared' && !('autonomous' in row) && !('verified' in row) &&
    (!('declared_autonomous' in row) || typeof row.declared_autonomous === 'boolean') &&
    [row.agent_id, row.last_heartbeat_at, row.updated_at, row.status]
    .every(s => typeof s === 'string' && s.trim());
}

function scope(v: unknown): v is string {
  return typeof v === 'string' && /^[A-Za-z0-9._-]{1,128}$/.test(v);
}

function observed(v: unknown): number {
  if (typeof v !== 'string' || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,9})?Z$/.test(v)) return NaN;
  const t = Date.parse(v);
  return Number.isFinite(t) && new Date(t).toISOString().slice(0, 19) === v.slice(0, 19) ? t : NaN;
}

function label(v: unknown, model = false): v is string {
  return typeof v === 'string' && v.length <= 128 && !v.includes('..') &&
    !/^(?:unknown|unattributed|none|unspecified|undefined|null|localhost)$/i.test(v) &&
    (model ? /^(?:[A-Za-z0-9][A-Za-z0-9_+-]*\/)?[A-Za-z0-9][A-Za-z0-9._+-]*$/ : /^[A-Za-z0-9][A-Za-z0-9._+-]*$/).test(v);
}

// A controller-only read carries no managed worker, lease or job data.
// An unavailable, stale or ambiguous snapshot must never look like an empty roster.
export function fleetResult(input: unknown, managed: boolean, scientists: boolean, org?: string): Args {
  const row = input as Args;
  if (!row || typeof row !== 'object' || row.visibility !== 'private_included' ||
      !scope(row.org) || (org !== undefined && row.org !== org) || !scope(row.project) ||
      'error' in row || 'operations' in row || ('ok' in row && row.ok !== true))
    throw new Error('Missing or mismatched private IAM fleet scope');
  if (!scientists) {
    if (!validZooResult('fleet', row, managed)) throw new Error('Missing managed queue evidence');
    return row;
  }
  if (managed && !validResponse('fleet', row, true)) throw new Error('Missing managed queue evidence');
  if (!managed && ((row.sources as Args | undefined)?.queue !== 'omitted' ||
      !Array.isArray(row.data) || row.data.length !== 0 || row.total !== 0))
    throw new Error('Unexpected managed queue response');
  switch (row.scientist_source) {
    case 'ready': break;
    case 'omitted': throw new Error('Science declarations omitted');
    case 'unavailable': throw new Error('Science declarations unavailable');
    case 'unsupported': case undefined: throw new Error('Science declarations unsupported');
    default: throw new Error('Unknown Science declaration source');
  }
  if (row.scientist_scope !== undefined && row.scientist_scope !== 'own_reports' && row.scientist_scope !== 'project')
    throw new Error('Invalid Science declaration scope');
  const now = Date.now();
  const generated = observed(row.generated_at);
  if (!(generated <= now && now - generated < 90000) || !Array.isArray(row.scientists))
    throw new Error('Missing or stale Science snapshot');
  const seen = new Set<string>();
  const allowed = new Set(['project', 'agent_id', 'host', 'source', 'autonomous', 'status', 'harness',
    'model', 'model_revision', 'study_id', 'last_seen', 'expires_at']);
  for (const c of row.scientists) {
    const last = observed(c?.last_seen), end = observed(c?.expires_at);
    if (!c || c.source !== 'declared' || c.project !== row.project ||
        Object.keys(c).some(k => !allowed.has(k)) ||
        !label(c.agent_id) || !label(c.host) || c.host.includes('.') ||
        !['active', 'idle', 'busy', 'blocked', 'running'].includes(c.status) ||
        ('autonomous' in c && typeof c.autonomous !== 'boolean') ||
        ['harness', 'study_id'].some(k => k in c && !label(c[k])) ||
        ['model', 'model_revision'].some(k => k in c && !label(c[k], true)) ||
        ('model_revision' in c && !c.model) ||
        !(last <= now && end > now && end - last <= 3600000))
      throw new Error('Invalid, expired or out-of-scope Science declaration');
    const key = (c.host + '/' + c.agent_id).toLowerCase();
    if (seen.has(key)) throw new Error('Ambiguous Science controller identity');
    seen.add(key);
  }
  if (managed) return row;
  const { visibility, org: organization, project, generated_at, scientist_source } = row;
  return { visibility, org: organization, project, generated_at, scientist_source,
    ...(row.scientist_scope === undefined ? {} : { scientist_scope: row.scientist_scope }), scientists: row.scientists };
}

function currentFleetTime(v: unknown): boolean {
  const age = Date.now() - observed(v);
  return age >= 0 && age <= 90000;
}

function validFleetEntry(row: any): boolean {
  const present = (value: unknown) => typeof value === 'string' && value.length > 0;
  if (!present(row?.id) || row.source !== 'compute' || !present(row.status)) return false;
  if (row.kind === 'worker') return row.worker?.id === row.id && !('job' in row) &&
    (row.worker.busy_known === undefined || (typeof row.worker.busy_known === 'boolean' && typeof row.worker.busy === 'boolean'));
  const j = row.job;
  if (row.kind !== 'job' || 'worker' in row || !present(j?.job_id) || !present(j.namespace) || !present(j.run_id)) return false;
  if (row.status !== 'running') return true;
  const start = observed(j.started), beat = observed(j.heartbeat), seen = observed(j.worker_observed_at);
  const now = Date.now();
  // Keep sub-millisecond event ordering when both instants fall in one JS millisecond.
  const nanos = (t: string) => (t.slice(19, -1).slice(1) + '000000000').slice(0, 9);
  return start <= beat && (start !== beat || nanos(j.started) <= nanos(j.heartbeat)) &&
    beat <= now && now < observed(j.lease_expiry) &&
    seen >= Math.floor(start / 1000) * 1000 && seen <= now && now - seen <= 90000 &&
    j.state === 'running' && j.claim === 'signed_device' && j.heartbeat_state === 'fresh' &&
    Number.isSafeInteger(j.attempt) && j.attempt > 0 && present(j.claimed_worker) && present(j.worker_observed_at) &&
    present(j.heartbeat) && present(j.lease_expiry) && !('closed' in j);
}

export function validZooResult(action: string, response: unknown, privateRead = false): boolean {
  const row = response as Args;
  if (action === 'fleet' && row && typeof row === 'object' &&
      ('scientist_scope' in row || (row.scientist_source !== undefined && row.scientist_source !== 'omitted') ||
      (row.scientists !== undefined && (!Array.isArray(row.scientists) || row.scientists.length !== 0)))) return false;
  return validResponse(action, response, privateRead);
}

function validResponse(action: string, response: unknown, privateRead: boolean): boolean {
  if (!response || Array.isArray(response) || typeof response !== 'object') return false;
  const row = response as Args;
  if (!privateRead && ('scientist_scope' in row || 'scientists' in row || 'scientist_source' in row)) return false;
  if (!Object.keys(row).length || ('operations' in row && 'stage' in row)) return false;
  if ('visibility' in row && row.visibility !== (privateRead ? 'private_included' : 'public')) return false;
  if (action === 'fleet') return privateRead && row.visibility === 'private_included' &&
    (row.sources as Args | undefined)?.queue === 'ready' && currentFleetTime(row.observed_at) &&
    Boolean(row.summary && typeof row.summary === 'object' && !Array.isArray(row.summary)) &&
    typeof row.org === 'string' && row.org.length > 0 && currentFleetTime(row.generated_at) &&
    Array.isArray(row.alerts) && Array.isArray(row.agents) && row.agents.every(validAgent) &&
    Array.isArray(row.data) && Number.isSafeInteger(row.total) && row.data.length <= Number(row.total) &&
    row.data.every(entry => validFleetEntry(entry) &&
      (entry.status !== 'running' || entry.kind !== 'job' || (row.sources as Args).claims === 'ready'));
  if (action === 'gates' && 'generation' in row) return Array.isArray(row.models);
  if (action === 'update_model' || action === 'update_gate') return privateRead &&
    row.visibility === 'private_included' && typeof (row.model as Args | undefined)?.id === 'string';
  if (action === 'status' || action === 'gates' || action === 'verify') {
    if (!Array.isArray(row.gate_specs) || !row.gate_specs.length ||
        !row.gate_specs.every(g => g && typeof g.id === 'string' && typeof g.name === 'string' && typeof g.version === 'string' && typeof g.required === 'boolean' && typeof g.receipt_key === 'string')) return false;
    if (action === 'status') return Boolean(row.kpis && typeof row.kpis === 'object');
    return typeof (row.model as Args | undefined)?.id === 'string';
  }
  if (action === 'add_revision') return typeof row.digest === 'string' && (row.card as Args | undefined)?.visibility === 'private';
  if (action === 'revisions') return Array.isArray(row.data) && Number.isSafeInteger(row.total)
    && row.data.every(r => r?.card?.visibility === 'private' && typeof r.digest === 'string');
  if (['portfolio', 'benchmarks', 'compare', 'leaderboard', 'pareto','experiments','hypotheses','claims','receipts','papers','evaluations','replications','contributions','rewards','optimizations','verifications','challenges','releases'].includes(action)) {
    return Array.isArray(row.data) && Number.isSafeInteger(row.total);
  }
  return true;
}

function optional(args: Args, key: string): string | undefined {
  const value = args[key];
  if (value === undefined) return;
  if (typeof value !== 'string' || !value.trim()) throw new Error(key + ' must be non-empty text');
  return value.trim();
}

function required(args: Args, key: string): string {
  const value = optional(args, key);
  if (!value) throw new Error(key + ' required');
  return value;
}

function modelSelection(args: Args): string | undefined {
  const model = optional(args, 'model');
  const id = optional(args, 'id');
  if (model && id && model !== id) throw new Error('model and id must agree');
  return model ?? id;
}

function revision(args: Args, org?: string): Record<string, string> {
  if (args.visibility !== undefined && args.visibility !== 'private') throw new Error('revisions must be private');
  if ('certified' in args) throw new Error('certification is derived by Zoo');
  const phase = required(args, 'phase');
  if (!['design', 'training', 'evaluation', 'review', 'archived'].includes(phase)) throw new Error('unknown revision phase');
  const card: Record<string, string> = {
    model: required(args, 'model'), family: required(args, 'family'),
    phase, summary: required(args, 'summary'), visibility: 'private',
  };
  if (org) card.org = org;
  for (const key of ['run_id', 'job_id', 'parent', 'checkpoint_sha256', 'format', 'base_repository', 'base_revision']) {
    const value = optional(args, key);
    if (value) card[key] = value;
  }
  if (Boolean(card.checkpoint_sha256) !== Boolean(card.format)) throw new Error('checkpoint_sha256 and format must be supplied together');
  if (Boolean(card.base_repository) !== Boolean(card.base_revision)) throw new Error('base_repository and base_revision must be supplied together');
  if (card.parent && card.base_repository) throw new Error('choose a private parent or a listed base');
  if (phase === 'review' && !(card.run_id && card.checkpoint_sha256)) throw new Error('review needs a run and checkpoint');
  return card;
}

export function needsIAM(action: string): boolean {
  return action === 'add_revision' || action === 'revisions' || action === 'fleet';
}

function fleetRequest(args: Args, model?: string, org?: string, includePrivate?: boolean): ZooRequest {
  if ('include_scientists' in args && typeof args.include_scientists !== 'boolean')
    throw new Error('include_scientists must be a boolean');
  if ('project' in args || ('org' in args && (!org || args.org !== org)))
    throw new Error('Fleet uses the selected IAM project and organization');
  const scientists = args.include_scientists === true;
  const managed = includePrivate ?? !scientists;
  if (!managed && !scientists) throw new Error('fleet requires private access');
  if (scientists && Object.keys(args).some(k => !['action', 'org', 'include_scientists', 'include_private',
    ...(managed ? ['cursor', 'limit', 'history'] : [])].includes(k)))
    throw new Error('Science declarations are project-wide. Only managed jobs can be paginated.');
  const query: ZooRequest['query'] = {};
  if (managed) query.include_private = true;
  if (scientists) query.include_scientists = true;
  if (org) query.org = org;
  if (model) query.model = model;
  if (args.history !== undefined && typeof args.history !== 'boolean') throw new Error('history must be a boolean');
  if (args.history) query.history = true;
  for (const field of ['status', 'since', 'cursor']) {
    const value = optional(args, field);
    if (value) query[field] = value;
  }
  if (args.limit !== undefined) {
    if (typeof args.limit !== 'number' || !Number.isSafeInteger(args.limit) || args.limit < 1 || args.limit > 200)
      throw new Error('fleet limit must be 1–200');
    query.limit = args.limit;
  }
  return { method: 'GET', path: '/v1/zoo/fleet', query };
}

export function liveRequest(args: Args): string {
  const allowed = ['action', 'subaction', 'system', 'status', 'since', 'cursor', 'limit'];
  if (Object.keys(args).some(k => !allowed.includes(k)))
    throw new Error('Live accepts system, status, since, cursor and limit in the current IAM project');
  if ('subaction' in args && !['live', 'who'].includes(optional(args, 'subaction')?.toLowerCase() ?? ''))
    throw new Error('Invalid live subaction');
  const { path, query } = fleetRequest(args, optional(args, 'system'));
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) if (value !== undefined) params.set(key, String(value));
  return path + '?' + params.toString();
}

export function researchRequest(
  action: ResearchAction,
  args: Args,
  org: string | undefined,
  includePrivate: boolean | undefined,
  segment: (s: unknown, field: string) => string,
): ZooRequest {
  const query: ZooRequest['query'] = { org };
  if (action === 'add_revision') {
    return { method: 'POST', path: '/v1/zoo/revisions', query: {}, body: revision(args, org) };
  }
  const model = modelSelection(args);
  if (action === 'revisions') {
    if (model) query.model = model;
    if (args.page !== undefined) {
      if (typeof args.page !== 'number' || !Number.isSafeInteger(args.page) || args.page < 1) throw new Error('page must be a positive integer');
      query.page = args.page;
    }
    return { method: 'GET', path: '/v1/zoo/revisions', query };
  }
  if (action === 'fleet') {
    return fleetRequest(args, model, org, includePrivate);
  }
  query.include_private = includePrivate;
  if (action === 'gates' || action === 'verify' || action === 'lineage' || action === 'artifacts') {
    const name = segment(model, 'model');
    const id = encodeURIComponent(name);
    if (action === 'gates' && isGeneration(name)) return { method: 'GET', path: '/v1/zoo/generations/' + id, query };
    if (action === 'verify' && isGeneration(name)) throw new Error('verify requires an exact model ID');
    return { method: 'GET', path: '/v1/zoo/models/' + id + '/' + (action === 'verify' ? 'gates' : action), query };
  }
  if (action === 'status') return { method: 'GET', path: '/v1/zoo', query };
  if (action === 'portfolio') return { method: 'GET', path: '/v1/zoo/' + action, query };
  if (model) query.model = model;
  for (const field of ['domain', 'benchmark', 'cursor']) query[field] = optional(args, field);
  if (args.limit !== undefined) {
    if (typeof args.limit !== 'number' || !Number.isSafeInteger(args.limit) || args.limit < 1) throw new Error('limit must be a positive integer');
    query.limit = args.limit;
  }
  if (action === 'benchmarks' || action === 'leaderboard' || action === 'pareto' || action === 'compare') {
    if (action !== 'benchmarks') query.view = action;
    for (const field of ['metric', 'track', 'axis']) query[field] = optional(args, field);
    if (query.axis && !fields.axis.enum.includes(String(query.axis))) throw new Error('unknown resource axis');
    if (action === 'compare') {
      if (model || !Array.isArray(args.models) || args.models.length < 2) throw new Error('compare needs at least two models');
      const ids = args.models.map(entry => segment(entry, 'models'));
      if (ids.some(id => id.includes(',')) || new Set(ids).size !== ids.length) throw new Error('use distinct model IDs without commas');
      query.models = ids.join(',');
    }
    return { method: 'GET', path: '/v1/zoo/benchmarks', query };
  }
  return { method: 'GET', path: '/v1/zoo/' + action, query };
}
