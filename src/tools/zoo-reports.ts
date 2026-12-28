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
  agent_heartbeat: ['agent_id', 'declared_autonomous', ...labels, ...Object.keys(heartbeat), ...steps],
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
  if ('declared_autonomous' in args) {
    if (typeof args.declared_autonomous !== 'boolean') throw new Error('declared_autonomous must be a boolean');
    body.declared_autonomous = args.declared_autonomous;
  }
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
    if (!/^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/.test(String(row.value)) ||
        !Number.isFinite(Number(row.value))) throw new Error('Expected a finite decimal measurement');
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

type Subject = { id: string; digest: string; approved: boolean };

function exactAudit(path: string, body: Args, row: Args): boolean {
  const parts = path.split('/');
  if (!present(row.family) || !present(row.generation) || !present(row.artifact_key) ||
      !present(row.hf_revision) || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(row.hf_revision) ||
      !present(body.weight_sha256) || !/^[a-f0-9]{64}$/.test(body.weight_sha256) ||
      row.visibility !== 'private' || row.weight_sha256 !== body.weight_sha256 ||
      encodeURIComponent(row.family).toLowerCase() !== parts[4]?.toLowerCase() ||
      encodeURIComponent(row.generation).toLowerCase() !== parts[6]?.toLowerCase()) return false;
  if ('artifact_key' in body && (!present(body.artifact_key) || body.artifact_key.toLowerCase() !== row.artifact_key)) return false;
  if (!path.endsWith('/audits')) return present(body.artifact_key) && present(body.evidence_digest) &&
    /^[a-f0-9]{64}$/.test(body.evidence_digest) && row.evidence_digest === body.evidence_digest;
  if (!present(body.format) || !present(body.hf_repo) || row.hf_repo !== body.hf_repo) return false;
  const format = body.format.toLowerCase().replaceAll(' ', '-').replaceAll('gguf-ptq1_0', 'ptq1_0');
  return row.artifact_key === format + ':' + body.hf_repo.toLowerCase();
}

// Pin a single report in the current private generation before recording a
// decision. Resolve the artifact revision from the audit, never a model label.
export function reviewedArtifact(path: string, body: unknown, detail: unknown): string | undefined {
  if (!object(body) || !present(body.artifact_key) || typeof body.confirmed !== 'boolean' ||
      !object(detail) || 'error' in detail || 'operations' in detail || detail.visibility !== 'private_included' ||
      !present(detail.family) || !object(detail.generation) || !present(detail.generation.id) || !Array.isArray(detail.audits)) return;
  const key = body.artifact_key.toLowerCase();
  const rows = detail.audits.filter(a => object(a) && present(a.artifact_key) && a.artifact_key.toLowerCase() === key);
  const a = rows[0];
  if (rows.length !== 1 || !exactAudit(path, body, a) || detail.family.toLowerCase() !== a.family.toLowerCase() ||
      detail.generation.id.toLowerCase() !== a.generation.toLowerCase() ||
      a.confirmed !== !body.confirmed || a.status !== (body.confirmed ? 'ready' : 'confirmed') ||
      (!body.confirmed && a.confirmed_sha256 !== body.weight_sha256)) return;
  return a.hf_revision;
}

export function validAudit(path: string, body: unknown, revision: string | undefined, row: unknown): boolean {
  if (!object(body) || !object(row) || 'error' in row || 'operations' in row || row.visibility !== 'private_included' ||
      !object(row.audit) || !exactAudit(path, body, row.audit)) return false;
  const a = row.audit;
  if (path.endsWith('/audits')) return a.confirmed === false && a.hf_revision === body.hf_revision;
  if (!revision || a.hf_revision !== revision ||
      typeof body.confirmed !== 'boolean' || a.confirmed !== body.confirmed) return false;
  return body.confirmed
    ? a.status === 'confirmed' && a.confirmed_sha256 === body.weight_sha256 && present(a.confirmed_by)
    : a.status === 'ready' && (a.confirmed_sha256 === undefined || a.confirmed_sha256 === '');
}

// Approval creates the publication grant. Before approval, only the current
// paired digest is available. A withdrawal must also work during an outage.
export function releaseSubject(action: string, path: string, body: unknown): Subject | undefined {
  if (action !== 'publish' && action !== 'review') return;
  if (action === 'review' && object(body) && body.action === 'revoke') return;
  if (!object(body)) throw new Error('Missing release decision');
  const id = action === 'review' ? body.subject_id : path.split('/')[4];
  if (!present(id)) throw new Error('Missing release model');
  return { id: id.toLowerCase(), digest: claimID(body.subject_digest), approved: action === 'publish' };
}

export function matchesRelease(subject: Subject, row: unknown): boolean {
  if (!object(row) || 'error' in row || 'operations' in row || row.visibility !== 'private_included' ||
      !object(row.model) || row.model.id !== subject.id || !object(row.model.gates_summary)) return false;
  const gates = row.model.gates_summary;
  return gates.subject_digest === subject.digest && gates.paired_certified === true &&
    (!subject.approved || (row.model.certified === true && gates.publication_allowed === true));
}

function savedClaims(pub: Args): Args[] | undefined {
  const rows = pub.published_claims === undefined ? [] : pub.published_claims;
  if (!Array.isArray(rows) || rows.length > 32) return;
  const seen = new Set<string>();
  for (const c of rows) {
    if (!object(c) || !present(c.id) || !/^[0-9a-f]{64}$/.test(c.id) || seen.has(c.id)) return;
    seen.add(c.id);
  }
  return rows;
}

function matchesPublication(body: Args, pub: Args): boolean {
  if (pub.subject_digest !== body.subject_digest ||
      ('published_summary' in body && body.published_summary !== (pub.published_summary === undefined ? '' : pub.published_summary)) ||
      ('publish_gate_receipts' in body && body.publish_gate_receipts !== pub.publish_gate_receipts)) return false;
  const saved = savedClaims(pub);
  const requested = body.published_claims;
  if (!saved || requested === undefined) return !!saved;
  return Array.isArray(requested) && saved.length === requested.length && saved.every((c, i) => {
    const wanted = requested[i];
    return object(wanted) && (wanted.id === undefined || wanted.id === c.id) &&
      ['label', 'value', 'track', 'methodology', 'receipt_ref'].every(k => c[k] === wanted[k]);
  });
}

export function validReport(action: Report, reqPath: string, body: unknown, row: unknown): boolean {
  if (!object(row) || 'error' in row || 'operations' in row) return false;
  const path = reqPath.split('?')[0];
  if (action === 'agent_delete') return row.deleted === true && row.status === 'completed' && present(row.agent_id) &&
    path === '/v1/zoo/agents/' + encodeURIComponent(row.agent_id);
  if (action === 'review') return object(body) && row.kind === 'review' && row.visibility === 'private' &&
    present(body.subject_id) && row.model_slug === body.subject_id.toLowerCase() &&
    row.title === 'Release review · ' + body.action && row.receipt_ref === body.subject_digest &&
    row.message === (body.message ?? '') && present(row.id) && present(row.created_at);
  if (row.visibility !== 'private_included') return false;
  if (action === 'agent_heartbeat') return object(body) && object(row.agent) && validAgent(row.agent) &&
    row.agent.declared_autonomous === body.declared_autonomous &&
    row.agent.agent_id === body.agent_id && row.agent.status === (body.status ?? 'active');
  if (!object(row.model) || !present(row.model.id) || row.model.id !== path.split('/')[4]?.toLowerCase()) return false;
  const pub = row.model.publication;
  if (action === 'publish') {
    if (!object(body) || !object(pub) || !present(body.subject_digest)) return false;
    return matchesRelease({ id: row.model.id, digest: body.subject_digest, approved: true }, row) &&
      matchesPublication(body, pub);
  }
  const claim = path.split('/')[6];
  if (claim === 'all') return pub === undefined;
  if (!object(pub) || !present(pub.updated_at) || (pub.subject_digest !== undefined && pub.subject_digest !== '')) return false;
  const remaining = savedClaims(pub);
  return Boolean(remaining && remaining.every(c => c.id !== claim));
}
