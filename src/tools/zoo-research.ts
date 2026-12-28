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
  return row.source === 'declared' && [row.agent_id, row.last_heartbeat_at, row.updated_at, row.status]
    .every(s => typeof s === 'string' && s.trim());
}

function validFleetEntry(row: any): boolean {
  const present = (value: unknown) => typeof value === 'string' && value.length > 0;
  if (!present(row?.id) || row.source !== 'compute' || !present(row.status)) return false;
  if (row.kind === 'worker') return row.worker?.id === row.id && !('job' in row);
  const j = row.job;
  if (row.kind !== 'job' || 'worker' in row || !present(j?.job_id) || !present(j.namespace) || !present(j.run_id)) return false;
  if (row.status !== 'running') return true;
  return j.state === 'running' && j.claim === 'signed_device' && j.heartbeat_state === 'fresh' &&
    Number.isSafeInteger(j.attempt) && j.attempt > 0 && present(j.claimed_worker) && present(j.worker_observed_at) &&
    present(j.heartbeat) && present(j.lease_expiry) && !('closed' in j);
}

export function validZooResult(action: string, response: unknown, privateRead = false): boolean {
  if (!response || Array.isArray(response) || typeof response !== 'object') return false;
  const row = response as Args;
  if (!Object.keys(row).length || ('operations' in row && 'stage' in row)) return false;
  if ('visibility' in row && row.visibility !== (privateRead ? 'private_included' : 'public')) return false;
  if (action === 'fleet') return privateRead && row.visibility === 'private_included' &&
    (row.sources as Args | undefined)?.queue === 'ready' && typeof row.observed_at === 'string' && row.observed_at.length > 0 &&
    Boolean(row.summary && typeof row.summary === 'object' && !Array.isArray(row.summary)) &&
    typeof row.org === 'string' && row.org.length > 0 && typeof row.generated_at === 'string' && row.generated_at.length > 0 &&
    Array.isArray(row.alerts) && Array.isArray(row.agents) && row.agents.every(validAgent) &&
    Array.isArray(row.data) && Number.isSafeInteger(row.total) && row.data.length <= Number(row.total) &&
    row.data.every(validFleetEntry);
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

function fleetRequest(args: Args, model?: string, org?: string): ZooRequest {
  const query: ZooRequest['query'] = { include_private: true };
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
    if (includePrivate === false) throw new Error('fleet requires private access');
    return fleetRequest(args, model, org);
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
