/** Zoo accepts private declarations separately from release review and editorial export. */
import { isGeneration, validAgent, RESEARCH_FIELDS as fields } from './zoo-research.js';

export const REPORT_ACTIONS = ['agent_heartbeat', 'agent_delete', 'review', 'publish', 'retract'] as const;
type Report = (typeof REPORT_ACTIONS)[number];
type Args = Record<string, unknown>;
type Request = {
  method: 'POST' | 'DELETE';
  path: string;
  query?: { org?: string };
  body?: Args;
};

export function isReport(action: string): action is Report {
  return REPORT_ACTIONS.some(name => name === action);
}

export function auditDigest(value: unknown, field: string): string {
  const digest = typeof value === 'string' ? value.trim().toLowerCase().replace(/^sha256:/, '') : '';
  if (!/^[0-9a-f]{64}$/.test(digest)) throw new Error(field + ' requires a SHA-256 digest');
  return digest;
}

const heartbeat = {
  agent_harness: fields.agent_harness.enum,
  gpu_backend: fields.gpu_backend.enum,
  phase: ['train', 'distill', 'quantize', 'gate', 'bench', 'audit', 'eval', 'idle', 'blocked'],
  status: ['active', 'completed', 'failed'],
};
const labels = ['session_name', 'agent_llm', 'machine_id', 'hardware_class', 'target_model', 'study_id', 'job_id', 'last_metric', 'eta'];
const steps = ['step_current', 'step_total', 'ttl_seconds'];
const editorial = ['published_summary', 'publish_gate_receipts', 'published_claims'];
const allow: Record<Report, string[]> = {
  agent_heartbeat: ['agent_id', ...labels, ...Object.keys(heartbeat), ...steps],
  agent_delete: ['agent_id'],
  review: ['id', 'decision', 'subject_digest', 'message'],
  publish: ['id', 'subject_digest', ...editorial],
  retract: ['id', 'claim_id'],
};

function object(v: unknown): v is Args {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

const sensitive = /-----BEGIN |\b(?:(?:sk-|hk-)[A-Za-z0-9_-]{8,}|gh[po]_[A-Za-z0-9]{12,}|xox[baprs]-[A-Za-z0-9-]{10,}|Bearer\s+[A-Za-z0-9._-]{16,})\b/;

function text(value: unknown, field: string, bytes: number, publish = false): string {
  if (typeof value !== 'string' || (!value && field !== 'published_summary') || value.trim() !== value ||
      new TextEncoder().encode(value).length > bytes || /\p{Cc}/u.test(value) || sensitive.test(value) ||
      (publish && /[<>@]|:\/\//.test(value))) throw new Error('Invalid ' + field);
  return value;
}

function declaration(args: Args, agent: string, org?: string): Args {
  const body: Args = { agent_id: agent };
  if (org) body.org = org;
  for (const key of labels) if (key in args) body[key] = text(args[key], key, 256);
  for (const [key, choices] of Object.entries(heartbeat)) {
    if (!(key in args)) continue;
    const value = text(args[key], key, 256);
    if (!choices.includes(value)) throw new Error('Invalid ' + key);
    body[key] = value;
  }
  if (!body.target_model && !body.phase) throw new Error('A target_model or phase is required');
  for (const key of steps) {
    if (!(key in args)) continue;
    const value = args[key];
    if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0 ||
        (key === 'ttl_seconds' && value > 3600)) throw new Error('Invalid ' + key);
    body[key] = value;
  }
  if (body.step_total && Number(body.step_current) > Number(body.step_total)) throw new Error('Invalid step range');
  return body;
}

function claims(input: unknown): Args[] {
  if (!Array.isArray(input) || input.length > 32) throw new Error('Expected at most 32 claims');
  const seen = new Set<string>();
  const props = fields.published_claims.items.properties;
  return input.map(c => {
    if (!object(c) || Object.keys(c).some(k => !Object.hasOwn(props, k))) throw new Error('Invalid claim fields');
    const label = text(c.label, 'label', 128, true);
    const track = text(c.track, 'track', 64, true);
    if (!label.includes(' / ') || !props.track.enum.includes(track)) throw new Error('Invalid claim label or track');
    const receipt_ref = auditDigest(c.receipt_ref, 'receipt_ref');
    const key = JSON.stringify([track, label, receipt_ref]);
    if (seen.has(key)) throw new Error('Duplicate claim');
    seen.add(key);
    const row: Args = { label, track, receipt_ref, value: text(c.value, 'value', 64, true),
      methodology: text(c.methodology, 'methodology', 480, true) };
    if ('id' in c) row.id = claimID(c.id);
    return row;
  });
}

function claimID(value: unknown): string {
  if (typeof value !== 'string' || !/^[0-9a-f]{64}$/.test(value)) throw new Error('Invalid claim ID');
  return value;
}

export function reportRequest(action: Report, args: Args, org?: string): Request {
  const permitted = ['action', 'org', 'include_private', ...allow[action]];
  if (Object.keys(args).some(k => !permitted.includes(k))) throw new Error('Unexpected field for ' + action);
  if (('org' in args && (!org || args.org !== org)) || ('include_private' in args && args.include_private !== true))
    throw new Error('Select a valid private IAM scope');
  if (action === 'agent_heartbeat' || action === 'agent_delete') {
    const agent = text(args.agent_id, 'agent_id', 128);
    if (!/^[A-Za-z0-9][A-Za-z0-9.:_-]{0,127}$/.test(agent)) throw new Error('Invalid agent_id');
    if (action === 'agent_delete') return { method: 'DELETE', path: '/v1/zoo/agents/' + encodeURIComponent(agent), query: { org } };
    return { method: 'POST', path: '/v1/zoo/agents/heartbeat', body: declaration(args, agent, org) };
  }
  if (args.include_private !== true) throw new Error('Release decisions require include_private=true');
  const id = text(args.id, 'id', 256);
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(id) || id.includes('..') || isGeneration(id))
    throw new Error('An exact model ID is required');
  const path = '/v1/zoo/models/' + id + '/publish';
  if (action === 'retract') {
    const claim = args.claim_id === 'all' ? 'all' : claimID(args.claim_id);
    return { method: 'DELETE', path: path + '/' + claim };
  }
  const body: Args = { subject_digest: auditDigest(args.subject_digest, 'subject_digest') };
  if (action === 'review') {
    if (!fields.decision.enum.includes(text(args.decision, 'decision', 16))) throw new Error('Select approve or revoke');
    body.action = args.decision;
    body.subject_id = id;
    if ('message' in args) body.message = text(args.message, 'message', 4096);
    return { method: 'POST', path: '/v1/zoo/updates', body };
  }
  if (!editorial.some(key => key in args)) throw new Error('Explicit editorial decision required');
  if ('published_summary' in args) body.published_summary = text(args.published_summary, 'published_summary', 640, true);
  if ('publish_gate_receipts' in args) {
    if (typeof args.publish_gate_receipts !== 'boolean') throw new Error('publish_gate_receipts must be boolean');
    body.publish_gate_receipts = args.publish_gate_receipts;
  }
  if ('published_claims' in args) body.published_claims = claims(args.published_claims);
  return { method: 'POST', path, body };
}

function present(v: unknown): v is string {
  return typeof v === 'string' && Boolean(v.trim());
}

export function validReport(action: Report, reqPath: string, body: unknown, row: unknown): boolean {
  if (!object(row) || 'error' in row || 'operations' in row) return false;
  const path = reqPath.split('?')[0];
  if (action === 'agent_delete') return row.deleted === true && row.status === 'completed' && present(row.agent_id) &&
    path === '/v1/zoo/agents/' + encodeURIComponent(row.agent_id);
  if (action === 'review') return object(body) && row.kind === 'review' && row.visibility === 'private' &&
    row.model_slug === body.subject_id && row.receipt_ref === body.subject_digest && present(row.id) && present(row.created_at);
  if (row.visibility !== 'private_included') return false;
  if (action === 'agent_heartbeat') return object(body) && object(row.agent) && validAgent(row.agent) &&
    row.agent.agent_id === body.agent_id && row.agent.status === (body.status ?? 'active');
  if (!object(row.model) || !present(row.model.id) || row.model.id.toLowerCase() !== path.split('/')[4]?.toLowerCase()) return false;
  const pub = row.model.publication;
  if (action === 'publish') return object(body) && object(pub) && pub.subject_digest === body.subject_digest;
  return pub === undefined || (object(pub) && (pub.subject_digest === undefined || pub.subject_digest === ''));
}
