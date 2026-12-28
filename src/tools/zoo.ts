/**
 * zoo — First-class Hanzo Model Zoo MCP tool (HIP-0300).
 *
 * Mirrors `rust/src/tools/zoo_tool.rs` 1-to-1 across all 10 AI species
 * (`zen` 1-8, `kai`, `enso`, `sekai`, `jin`, `satori`, `zoo`, `search`,
 * `guard`, `agents`) via `/v1/zoo/*`:
 *
 *   overview             GET  /v1/zoo/overview
 *   families             GET  /v1/zoo/families
 *   family               GET  /v1/zoo/families/:family
 *   generations          GET  /v1/zoo/generations
 *   generation           GET  /v1/zoo/generations/:gen or /v1/zoo/families/:family/generations/:gen
 *   update_generation    PUT  /v1/zoo/families/:family/generations/:gen
 *   post_update          POST /v1/zoo/families/:family/generations/:gen/updates
 *   claim             POST /v1/zoo/families/:family/generations/:gen/claim
 *   renew             POST /v1/zoo/families/:family/generations/:gen/renew
 *   release           POST /v1/zoo/families/:family/generations/:gen/release
 *   release_index     GET  /v1/zoo/release-index
 *   audit             POST /v1/zoo/families/:family/generations/:gen/audits
 *   confirm           POST /v1/zoo/families/:family/generations/:gen/confirm
 *   updates              GET  /v1/zoo/updates
 *   models               GET  /v1/zoo/models
 *   model                GET  /v1/zoo/models/:id
 *   agent_heartbeat      POST /v1/zoo/agents/heartbeat
 *   agent_delete         DELETE /v1/zoo/agents/:agent_id
 *   review               POST /v1/zoo/updates
 *   publish              POST /v1/zoo/models/:id/publish
 *   retract              DELETE /v1/zoo/models/:id/publish/:claim_id
 *   update_model         POST /v1/zoo/models/:id/status
 *   update_gate          POST /v1/zoo/models/:id/gates
 *   specimen             GET  /v1/zoo/specimens/:id
 *   specimen_ancestors   GET  /v1/zoo/specimens/:id/ancestors
 *   specimen_descendants GET  /v1/zoo/specimens/:id/descendants
 *   runs                 GET  /v1/zoo/runs
 *   datasets             GET  /v1/zoo/datasets
 *   commons              GET  /v1/zoo/commons or /v1/zoo/commons/:id
 *   memory_banks         GET  /v1/zoo/memory-banks or /v1/zoo/memory-banks/:id
 *   federated            GET  /v1/zoo/federated
 *   chain                GET  /v1/zoo/chain
 *   health               GET  /v1/zoo/health
 *   dashboard_url        local { dashboard_url, stream_url (app SSE), realtime (native ZAP) }
 */

import { Tool, ToolResult } from '../types/index.js';
import {
  applyHanzoOrgHeader,
  hanzoFetch,
  NO_KEY,
  requireHanzoToken,
  resolveHanzoApiBase,
  resolveHanzoToken,
  SignedOut,
} from './hanzo-auth.js';
import { refusal } from './refusal.js';
import {
  ZOO_ACTIONS,
  ZOO_DESCENDANT_RELATIONS,
  ZOO_GATE_STATUSES,
  type ZooDescendantRelation,
  ZOO_INPUT_SCHEMA,
  ZOO_SPECIES,
  ZOO_TOOL_DESCRIPTION,
  type ZooAction,
  type ZooSpecies,
} from './zoo-schema.js';

import {
  auditDigest, isReport, matchesRelease, releaseSubject, reportRequest,
  REPORT_ACTIONS, reviewedArtifact, validAudit, validReport,
} from './zoo-reports.js';
import { dashboardLinks, fleetResult, isGeneration, needsIAM, researchRequest, validZooResult, RESEARCH_ACTIONS, type ResearchAction } from './zoo-research.js';

export { ZOO_ACTIONS, ZOO_SPECIES, ZOO_DESCENDANT_RELATIONS, ZOO_GATE_STATUSES, type ZooAction, type ZooSpecies, type ZooDescendantRelation };
export type { ZooGateStatus } from './zoo-schema.js';

const ZOO_ACTION_SET = new Set<string>(ZOO_ACTIONS);
const ZOO_WRITE_ACTIONS = new Set<string>([
  'update_generation',
  'post_update',
  'update_model',
  'update_gate',
  'claim',
  'renew',
  'release',
  'audit',
  'confirm',
  ...REPORT_ACTIONS,
]);
const DESCENDANT_RELATION_SET = new Set<string>(ZOO_DESCENDANT_RELATIONS);
const GATE_STATUS_SET = new Set<string>(ZOO_GATE_STATUSES);
const GATE_ID_RE = /^G([1-9]|1[0-2])$/;
const ORG_RE = /^[A-Za-z0-9._-]{1,128}$/;
const DEFAULT_ZOO_ORG = 'hanzo';

function okEnvelope(action: string, data: unknown): ToolResult {
  return {
    content: [
      {
        type: 'text',
        text: JSON.stringify(
          { ok: true, data, error: null, meta: { tool: 'zoo', action } },
          null,
          2,
        ),
      },
    ],
  };
}

function errEnvelope(action: string, code: string, message: string): ToolResult {
  return {
    content: [
      {
        type: 'text',
        text: JSON.stringify(
          { ok: false, data: null, error: { code, message }, meta: { tool: 'zoo', action } },
          null,
          2,
        ),
      },
    ],
    isError: true,
  };
}

function nonEmptyString(v: unknown): string | undefined {
  if (typeof v !== 'string') return undefined;
  const s = v.trim();
  return s ? s : undefined;
}

function optionalBool(v: unknown, field: string): boolean | undefined {
  if (v === undefined || v === null) return undefined;
  if (typeof v === 'boolean') return v;
  if (typeof v === 'string') {
    const s = v.trim().toLowerCase();
    if (s === 'true' || s === '1') return true;
    if (s === 'false' || s === '0') return false;
  }
  throw new Error(`${field} must be a boolean`);
}

function optionalNonNegInt(v: unknown, field: string): number | undefined {
  if (v === undefined || v === null || v === '') return undefined;
  const n = typeof v === 'number' ? v : typeof v === 'string' ? Number(v.trim()) : Number.NaN;
  if (!Number.isFinite(n) || !Number.isInteger(n) || n < 0) {
    throw new Error(`${field} must be a non-negative integer`);
  }
  return n;
}

function optionalNonNegNumber(v: unknown, field: string): number | undefined {
  if (v === undefined || v === null || v === '') return undefined;
  const n = typeof v === 'number' ? v : typeof v === 'string' ? Number(v.trim()) : Number.NaN;
  if (!Number.isFinite(n) || n < 0) {
    throw new Error(`${field} must be a non-negative number`);
  }
  return n;
}

function optionalFencingToken(v: unknown): number | undefined {
  if (v === undefined || v === null) return undefined;
  const value = typeof v === 'string' && /^\d+$/.test(v.trim()) ? Number(v.trim()) : v;
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value <= 0)
    throw new Error('fencing_token must be a positive safe integer');
  return value;
}

function validateSegment(raw: unknown, field: string): string {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s) throw new Error(`${field} required`);
  if (
    new TextEncoder().encode(s).length > 256 ||
    s === '.' ||
    /[\u0000-\u001f\u007f]/.test(s) ||
    s.includes('/') ||
    s.includes('\\') ||
    s.includes('?') ||
    s.includes('#') ||
    s.includes('..') ||
    /\s/.test(s)
  ) {
    throw new Error(`invalid ${field} ${JSON.stringify(raw)}`);
  }
  return s;
}

function resolveOrg(raw: unknown): string | undefined {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s) return undefined;
  if (!ORG_RE.test(s)) {
    throw new Error(`invalid org slug ${JSON.stringify(raw)}: use letters, digits, '.', '_', or '-'`);
  }
  return s;
}

function validateDescendantRelation(raw: unknown): ZooDescendantRelation | undefined {
  if (raw === undefined || raw === null) return undefined;
  if (typeof raw !== 'string') {
    throw new Error(`relation must be one of: ${ZOO_DESCENDANT_RELATIONS.join(', ')}`);
  }
  const s = raw.trim().toLowerCase();
  if (!s) return undefined;
  if (!DESCENDANT_RELATION_SET.has(s)) {
    throw new Error(`relation must be one of: ${ZOO_DESCENDANT_RELATIONS.join(', ')}`);
  }
  return s as ZooDescendantRelation;
}

function buildUpdateModelPayload(args: Record<string, any>): Record<string, unknown> {
  if (args.certified !== undefined && args.certified !== null) {
    throw new Error('certified cannot be set directly; certification is strictly derived server-side from G1..G12 receipts');
  }
  const payload: Record<string, unknown> = {};
  for (const field of ['status', 'owner', 'eta', 'active_job_id', 'hardware_class', 'notes', 'summary'] as const) {
    if (args[field] !== undefined && args[field] !== null) {
      if (typeof args[field] !== 'string') throw new Error(`${field} must be a string`);
      if (field === 'status' && ['certified', 'published'].includes(args[field].trim().toLowerCase())) throw new Error('certification and publication require verified evidence');
      payload[field] = args[field];
    }
  }
  if (args.blockers !== undefined && args.blockers !== null) {
    if (!Array.isArray(args.blockers) || !args.blockers.every((x: unknown) => typeof x === 'string')) {
      throw new Error('blockers must be an array of strings');
    }
    payload.blockers = args.blockers;
  }
  if (Object.keys(payload).length === 0) {
    throw new Error('update_model requires at least one updatable field');
  }
  return payload;
}

function buildUpdateGatePayload(args: Record<string, any>): Record<string, unknown> {
  if (args.certified !== undefined && args.certified !== null) {
    throw new Error('certified cannot be set directly; certification is strictly derived server-side from G1..G12 receipts');
  }
  const format = nonEmptyString(args.format);
  if (!format) {
    throw new Error('format required (e.g. bf16, nvfp4, mlx-4bit, gguf-ptq1_0)');
  }
  if (!Array.isArray(args.gates) || args.gates.length === 0) {
    throw new Error('gates must be a non-empty array of G1..G12 gate results');
  }
  const gates = args.gates.map((entry: unknown, idx: number) => {
    if (!entry || typeof entry !== 'object' || Array.isArray(entry)) {
      throw new Error(`gates[${idx}] must be an object`);
    }
    const g = entry as Record<string, unknown>;
    if (g.certified !== undefined && g.certified !== null) {
      throw new Error('certified cannot be set directly; certification is strictly derived server-side from G1..G12 receipts');
    }
    const gateRaw = typeof g.gate === 'string' ? g.gate.trim().toUpperCase() : '';
    if (!GATE_ID_RE.test(gateRaw)) {
      throw new Error(`gates[${idx}].gate must be G1..G12`);
    }
    const statusRaw = typeof g.status === 'string' ? g.status.trim().toLowerCase() : '';
    if (!GATE_STATUS_SET.has(statusRaw)) {
      throw new Error(`gates[${idx}].status must be one of: ${ZOO_GATE_STATUSES.join(', ')}`);
    }
    const out: Record<string, unknown> = { gate: gateRaw, status: statusRaw };
    if (g.score !== undefined && g.score !== null) {
      if (typeof g.score !== 'number' || !Number.isFinite(g.score)) {
        throw new Error(`gates[${idx}].score must be a finite number`);
      }
      out.score = g.score;
    }
    if (g.receipt_ref !== undefined && g.receipt_ref !== null) {
      if (typeof g.receipt_ref !== 'string') throw new Error(`gates[${idx}].receipt_ref must be a string`);
      const ref = g.receipt_ref.trim();
      if (ref) out.receipt_ref = ref;
    }
    if (g.detail !== undefined && g.detail !== null) {
      if (typeof g.detail !== 'string') throw new Error(`gates[${idx}].detail must be a string`);
      const detail = g.detail.trim();
      if (detail) out.detail = detail;
    }
    return out;
  });

  const payload: Record<string, unknown> = { format, gates };
  for (const field of [
    'label', 'role', 'gate_binary', 'checkpoint_sha256', 'hardware_class', 'hf_repo',
    'artifact_revision', 'config_sha256', 'tokenizer_sha256', 'runtime_sha256',
    'parent_checkpoint_sha256', 'gate_version',
  ] as const) {
    if (args[field] !== undefined && args[field] !== null) {
      if (typeof args[field] !== 'string') throw new Error(`${field} must be a string`);
      const v = args[field].trim();
      if (v) payload[field] = v;
    }
  }
  const noteRaw = args.note ?? args.notes;
  if (noteRaw !== undefined && noteRaw !== null) {
    if (typeof noteRaw !== 'string') throw new Error('note must be a string');
    const v = noteRaw.trim();
    if (v) payload.note = v;
  }
  return payload;
}

function qs(params: Record<string, string | number | boolean | undefined>): string {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== '') p.set(k, String(v));
  }
  const s = p.toString();
  return s ? `?${s}` : '';
}

function resolveAuth(required: boolean): { ok: true; token?: string } | { ok: false; code: string; message: string } {
  if (process.env.HANZO_API_KEY_FILE !== undefined || required) {
    const auth = requireHanzoToken();
    if (!auth.ok) {
      return { ok: false, code: 'NO_API_KEY', message: auth.error || NO_KEY };
    }
    return { ok: true, token: auth.token };
  }
  const token = resolveHanzoToken();
  return { ok: true, token: token || undefined };
}

function extractErrorMessage(body: unknown): string {
  if (body && typeof body === 'object') {
    const b = body as any;
    for (const c of [b?.error?.message, b?.message, b?.msg, b?.error]) {
      if (typeof c === 'string' && c.trim()) return c.trim();
    }
  }
  return 'request failed';
}

async function callZoo(
  action: string,
  method: 'GET' | 'PUT' | 'POST' | 'DELETE',
  reqPath: string,
  opts: {
    token?: string;
    org?: string;
    body?: unknown;
  },
): Promise<ToolResult> {
  const headers: Record<string, string> = applyHanzoOrgHeader({
    Accept: 'application/json',
    ...(opts.body !== undefined ? { 'Content-Type': 'application/json' } : {}),
  });
  if (opts.token) headers['Authorization'] = `Bearer ${opts.token}`;
  if (opts.org) headers['X-Org-Id'] = opts.org;

  const base = resolveHanzoApiBase();
  const subject = releaseSubject(action, reqPath, opts.body);
  const audit = action === 'confirm' || action === 'audit';
  let revision: string | undefined;
  const checkRelease = async (after: boolean): Promise<ToolResult | undefined> => {
    const code = after ? 'INCOMPLETE' : 'REVIEW_REQUIRED';
    const message = after
      ? 'Approval could not be confirmed. Inspect private gates before retrying.'
      : 'No matching private release evidence. Review the current digest before proceeding.';
    try {
      const resource = subject ? '/v1/zoo/models/' + encodeURIComponent(subject.id) : reqPath.slice(0, -'/confirm'.length);
      const url = base + resource + '?include_private=true';
      const snapshot = await hanzoFetch(url, { method: 'GET', headers, redirect: 'error', cache: 'no-store' });
      const text = await snapshot.text();
      const refused = refusal(snapshot.status, text);
      if (refused && !after) return refused.result;
      if (snapshot.ok) {
        const row: unknown = JSON.parse(text);
        if (subject && matchesRelease({ ...subject, approved: after || subject.approved }, row)) return;
        if (action === 'confirm') {
          revision = reviewedArtifact(reqPath, opts.body, row);
          if (revision) return;
        }
      }
    } catch (e) {
      if (e instanceof SignedOut && !after) return errEnvelope(action, 'SIGNED_OUT', e.message);
    }
    return errEnvelope(action, code, message);
  };
  if (subject || action === 'confirm') {
    const denied = await checkRelease(false);
    if (denied) return denied;
  }
  let res: Response;
  try {
    res = await hanzoFetch(`${base}${reqPath}`, {
      method,
      headers,
      redirect: 'error',
      cache: 'no-store',
      ...(opts.body !== undefined ? { body: JSON.stringify(opts.body) } : {}),
    });
  } catch (e: any) {
    if (e instanceof SignedOut) {
      return errEnvelope(action, 'SIGNED_OUT', e.message);
    }
    return errEnvelope(action, 'UPSTREAM', e?.message || 'request failed');
  }

  const text = await res.text();
  let parsed: unknown = null;
  if (text.trim()) {
    try {
      parsed = JSON.parse(text);
    } catch {
      if (res.ok) return errEnvelope(action, 'UPSTREAM', 'Zoo did not return JSON');
    }
  }

  const refused = refusal(res.status, text);
  if (refused) return refused.result;

  if (res.ok) {
    if (action === 'fleet') {
      const query = new URLSearchParams(reqPath.split('?')[1]);
      try {
        return okEnvelope(action, fleetResult(parsed, query.get('include_private') === 'true',
          query.get('include_scientists') === 'true', headers['X-Org-Id']));
      } catch (error) {
        return errEnvelope(action, 'INCOMPLETE', error instanceof Error && error.name === 'Error' ? error.message : 'Invalid fleet response');
      }
    }
    const valid = audit ? validAudit(reqPath, opts.body, revision, parsed)
      : isReport(action) ? validReport(action, reqPath, opts.body, parsed)
        : validZooResult(action, parsed, method !== 'GET' || new URLSearchParams(reqPath.split('?')[1]).get('include_private') === 'true');
    if (!valid) {
      return isReport(action) || audit
        ? errEnvelope(action, 'INCOMPLETE', 'The response did not match the requested change. Inspect the record before retrying.')
        : errEnvelope(action, 'UPSTREAM', 'Zoo returned an invalid response');
    }
    if (subject && action === 'review') {
      const unconfirmed = await checkRelease(true);
      if (unconfirmed) return unconfirmed;
    }
    return okEnvelope(action, parsed);
  }
  return errEnvelope(action, 'UPSTREAM', `${res.status}: ${extractErrorMessage(parsed)}`);
}

function copyNonEmptyStrings(
  args: Record<string, any>,
  target: Record<string, unknown>,
  fields: readonly string[],
): void {
  for (const field of fields) {
    const val = nonEmptyString(args[field]);
    if (val !== undefined) target[field] = val;
  }
}

export const zooTool: Tool = {
  name: 'zoo',
  description: ZOO_TOOL_DESCRIPTION,
  inputSchema: ZOO_INPUT_SCHEMA,
  handler: async (args: Record<string, any> = {}): Promise<ToolResult> => {
    const action = typeof args?.action === 'string' ? args.action.trim() : '';
    if (!ZOO_ACTION_SET.has(action)) {
      return errEnvelope(action || 'unknown', 'INVALID_ARGS', `action must be one of: ${ZOO_ACTIONS.join(', ')}`);
    }

    if (action === 'dashboard_url') {
      let realtimeOrg: string;
      try {
        realtimeOrg = resolveOrg(args?.org) ?? resolveOrg(process.env.HANZO_ORG) ?? DEFAULT_ZOO_ORG;
      } catch (e: any) {
        return errEnvelope(action, 'INVALID_ARGS', e.message);
      }
      return okEnvelope(action, dashboardLinks(resolveHanzoApiBase(), realtimeOrg));
    }

    let org: string | undefined;
    let includePrivate: boolean | undefined;
    try {
      org = resolveOrg(args?.org);
      includePrivate = optionalBool(args?.include_private, 'include_private');
      if (args.track != null && typeof args.track !== 'string') throw new Error('track must be a string');
      if (action === 'generation' && nonEmptyString(args.track)) {
        if (includePrivate === false || !nonEmptyString(args.family ?? args.species))
          throw new Error('Reading a generation track requires a family and private access');
        includePrivate = true;
      }
    } catch (e: any) {
      return errEnvelope(action, 'INVALID_ARGS', e.message);
    }

    const isWrite = ZOO_WRITE_ACTIONS.has(action);
    const auth = resolveAuth(isWrite || needsIAM(action) || includePrivate === true);
    if (!auth.ok) {
      return errEnvelope(action, auth.code, auth.message);
    }

    try {
      if ((isWrite || action === 'add_revision') && args.visibility !== undefined && args.visibility !== 'private') {
        throw new Error('Publication requires independent review');
      }
      if ((action === 'update_model' || action === 'update_gate') && isGeneration(validateSegment(args.id, 'id'))) {
        throw new Error('An exact model ID is required');
      }
      if (isReport(action)) {
        const request = reportRequest(action, args, org);
        return await callZoo(action, request.method, request.path + qs(request.query ?? {}), {
          token: auth.token, org, body: request.body,
        });
      }
      if (RESEARCH_ACTIONS.includes(action as ResearchAction)) {
        const request = researchRequest(action as ResearchAction, args, org, includePrivate, validateSegment);
        return await callZoo(action, request.method, request.path + qs(request.query), {
          token: auth.token, org, body: request.body,
        });
      }
      switch (action as ZooAction) {
        case 'overview':
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/overview${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );

        case 'families':
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/families${qs({
              species: nonEmptyString(args.species),
              family: nonEmptyString(args.family),
              q: nonEmptyString(args.q),
              org,
              include_private: includePrivate,
            })}`,
            { token: auth.token, org },
          );

        case 'family': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/families/${encodeURIComponent(fam)}${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );
        }

        case 'generations':
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/generations${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );

        case 'generation': {
          const famRaw = args.family ?? args.species;
          const hasFam = famRaw !== undefined && famRaw !== null && (typeof famRaw !== 'string' || famRaw.trim().length > 0);
          if (hasFam) {
            const fam = validateSegment(famRaw, 'family');
            const gen = validateSegment(args.generation ?? args.gen, 'generation');
            return await callZoo(
              action,
              'GET',
              `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}${qs({
                org,
                include_private: includePrivate,
                track: nonEmptyString(args.track),
              })}`,
              { token: auth.token, org },
            );
          }
          const gen = validateSegment(args.generation ?? args.gen ?? args.id, 'generation');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/generations/${encodeURIComponent(gen)}${qs({
              org,
              include_private: includePrivate,
            })}`,
            { token: auth.token, org },
          );
        }

        case 'update_generation': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          const gen = validateSegment(args.generation ?? args.gen, 'generation');
          const payload: Record<string, unknown> = {};
          if (org !== undefined) payload.org = org;
          if (['certified','bf16_gates_passed','quant_gates_passed','gate_total','gate_program','sha256_verified','formats','links','notes'].some(key => args[key] !== undefined)) {
            throw new Error('Use update_gate with model evidence, or update_model for notes');
          }
          const stringFields = ['stage', 'summary', 'owner', 'visibility', 'workstream', 'docs_markdown', 'next_milestone'] as const;
          for (const field of stringFields) {
            if (args[field] !== undefined) {
              if (typeof args[field] !== 'string') throw new Error(`${field} must be a string`);
              payload[field] = args[field];
            }
          }
          if (args.holder !== undefined && args.holder !== null) {
            if (typeof args.holder !== 'string') throw new Error('holder must be a string');
            const holder = args.holder.trim();
            if (holder) payload.holder = holder;
          }
          const fencingToken = optionalFencingToken(args.fencing_token);
          if (fencingToken !== undefined) payload.fencing_token = fencingToken;
          if (nonEmptyString(args.track)) {
            if (!fencingToken) throw new Error('Updating a generation track requires fencing_token');
            payload.track = args.track.trim();
          }
          if (args.blockers !== undefined) {
            if (!Array.isArray(args.blockers) || !args.blockers.every((x: unknown) => typeof x === 'string')) {
              throw new Error('blockers must be an array of strings');
            }
            payload.blockers = args.blockers;
          }
          const updateKeyCount = Object.keys(payload).filter(
            (k) => k !== 'org' && k !== 'fencing_token' && k !== 'holder' && k !== 'track',
          ).length;
          if (updateKeyCount === 0) {
            throw new Error('update_generation requires at least one updatable field');
          }
          return await callZoo(
            action,
            'PUT',
            `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'post_update': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          const gen = validateSegment(args.generation ?? args.gen, 'generation');
          const payload: Record<string, unknown> = {};
          if (org !== undefined) payload.org = org;
          copyNonEmptyStrings(args, payload, ['kind', 'title', 'body', 'commit_sha', 'receipt_url', 'visibility']);
          if (args.metrics !== undefined) {
            if (typeof args.metrics !== 'object' || args.metrics === null || Array.isArray(args.metrics)) {
              throw new Error('metrics must be an object');
            }
            payload.metrics = args.metrics;
          }
          if (!payload.title && !payload.body) {
            throw new Error('post_update requires title or body');
          }
          return await callZoo(
            action,
            'POST',
            `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}/updates`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'claim': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          const gen = validateSegment(args.generation ?? args.gen, 'generation');
          const payload: Record<string, unknown> = {};
          if (org !== undefined) payload.org = org;
          copyNonEmptyStrings(args, payload, ['holder', 'work', 'node', 'job_id', 'track']);
          const ttlSeconds = optionalNonNegInt(args.ttl_seconds, 'ttl_seconds');
          if (ttlSeconds !== undefined) payload.ttl_seconds = ttlSeconds;
          const force = optionalBool(args.force, 'force');
          if (force !== undefined) payload.force = force;
          return await callZoo(
            action,
            'POST',
            `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}/claim`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'renew': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          const gen = validateSegment(args.generation ?? args.gen, 'generation');
          const fencingToken = optionalFencingToken(args.fencing_token);
          if (fencingToken === undefined) {
            throw new Error('renew requires fencing_token');
          }
          const payload: Record<string, unknown> = { fencing_token: fencingToken };
          if (org !== undefined) payload.org = org;
          copyNonEmptyStrings(args, payload, ['holder', 'work', 'job_id', 'track']);
          const ttlSeconds = optionalNonNegInt(args.ttl_seconds, 'ttl_seconds');
          if (ttlSeconds !== undefined) payload.ttl_seconds = ttlSeconds;
          return await callZoo(
            action,
            'POST',
            `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}/renew`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'release': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          const gen = validateSegment(args.generation ?? args.gen, 'generation');
          const payload: Record<string, unknown> = {};
          if (org !== undefined) payload.org = org;
          copyNonEmptyStrings(args, payload, ['holder', 'track']);
          const fencingToken = optionalFencingToken(args.fencing_token);
          if (fencingToken !== undefined) payload.fencing_token = fencingToken;
          const force = optionalBool(args.force, 'force');
          if (!force && !fencingToken) throw new Error('release requires fencing_token');
          if (force !== undefined) payload.force = force;
          return await callZoo(
            action,
            'POST',
            `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}/release`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'release_index': {
          const confirmed = optionalBool(args.confirmed, 'confirmed');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/release-index${qs({
              species: nonEmptyString(args.species),
              family: nonEmptyString(args.family),
              status: nonEmptyString(args.status),
              confirmed,
              org,
              include_private: includePrivate,
            })}`,
            { token: auth.token, org },
          );
        }

        case 'audit': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          const gen = validateSegment(args.generation ?? args.gen, 'generation');
          const revision = nonEmptyString(args.hf_revision);
          if (!revision || !/^[0-9a-f]{40}([0-9a-f]{24})?$/i.test(revision))
            throw new Error('hf_revision must identify the exact audited revision');
          if (!nonEmptyString(args.format) || !nonEmptyString(args.hf_repo))
            throw new Error('audit requires format and hf_repo');
          const payload: Record<string, unknown> = {
            weight_sha256: auditDigest(args.weight_sha256, 'weight_sha256'),
          };
          if (org !== undefined) payload.org = org;
          copyNonEmptyStrings(args, payload, ['artifact_key', 'format', 'hf_repo', 'hf_revision', 'gate_program', 'track']);
          const hfMatch = optionalBool(args.hf_sha256_match, 'hf_sha256_match');
          if (hfMatch !== undefined) payload.hf_sha256_match = hfMatch;
          for (const field of ['gates_passed', 'gates_total'] as const) {
            const val = optionalNonNegInt(args[field], field);
            if (val !== undefined) payload[field] = val;
          }
          for (const field of ['decode_tok_s', 'ttft_ms', 'peak_vram_gib'] as const) {
            const val = optionalNonNegNumber(args[field], field);
            if (val !== undefined) payload[field] = val;
          }
          if (args.checks !== undefined && args.checks !== null) {
            if (typeof args.checks !== 'object' || Array.isArray(args.checks)) {
              throw new Error('checks must be an object keyed by audit dimension');
            }
            payload.checks = args.checks;
          }
          return await callZoo(
            action,
            'POST',
            `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}/audits`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'confirm': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          const gen = validateSegment(args.generation ?? args.gen, 'generation');
          const artifactKey = nonEmptyString(args.artifact_key);
          if (!artifactKey) throw new Error('artifact_key required');
          if (typeof args.confirmed !== 'boolean') throw new Error('confirm requires an explicit confirmed boolean');
          const payload: Record<string, unknown> = {
            artifact_key: artifactKey,
            weight_sha256: auditDigest(args.weight_sha256, 'weight_sha256'),
            evidence_digest: auditDigest(args.evidence_digest, 'evidence_digest'),
            confirmed: args.confirmed,
          };
          if (org !== undefined) payload.org = org;
          copyNonEmptyStrings(args, payload, ['note']);
          return await callZoo(
            action,
            'POST',
            `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}/confirm`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'updates': {
          const limit = optionalNonNegInt(args.limit, 'limit');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/updates${qs({
              species: nonEmptyString(args.species),
              family: nonEmptyString(args.family),
              generation: nonEmptyString(args.generation ?? args.gen),
              kind: nonEmptyString(args.kind),
              limit,
              org,
              include_private: includePrivate,
            })}`,
            { token: auth.token, org },
          );
        }

        case 'models':
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/models${qs({
              family: nonEmptyString(args.family ?? args.species),
              status: nonEmptyString(args.status),
              q: nonEmptyString(args.q),
              org,
              include_private: includePrivate,
            })}`,
            { token: auth.token, org },
          );

        case 'model': {
          const id = validateSegment(args.id, 'id');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/${isGeneration(id) ? 'generations' : 'models'}/${encodeURIComponent(id)}${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );
        }

        case 'update_model': {
          const id = validateSegment(args.id, 'id');
          const payload = buildUpdateModelPayload(args);
          return await callZoo(
            action,
            'POST',
            `/v1/zoo/models/${encodeURIComponent(id)}/status`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'update_gate': {
          const id = validateSegment(args.id, 'id');
          const payload = buildUpdateGatePayload(args);
          return await callZoo(
            action,
            'POST',
            `/v1/zoo/models/${encodeURIComponent(id)}/gates`,
            { token: auth.token, org, body: payload },
          );
        }

        case 'specimen': {
          const id = validateSegment(args.id, 'id');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/specimens/${encodeURIComponent(id)}${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );
        }

        case 'specimen_ancestors': {
          const id = validateSegment(args.id, 'id');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/specimens/${encodeURIComponent(id)}/ancestors${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );
        }

        case 'specimen_descendants': {
          const id = validateSegment(args.id, 'id');
          const relation = validateDescendantRelation(args.relation);
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/specimens/${encodeURIComponent(id)}/descendants${qs({
              relation,
              org,
              include_private: includePrivate,
            })}`,
            { token: auth.token, org },
          );
        }

        case 'runs': {
          const limit = optionalNonNegInt(args.limit, 'limit');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/runs${qs({
              study: nonEmptyString(args.study),
              model: nonEmptyString(args.model ?? args.system),
              domain: nonEmptyString(args.domain),
              benchmark: nonEmptyString(args.benchmark),
              limit,
              cursor: nonEmptyString(args.cursor),
              org,
              include_private: includePrivate,
            })}`,
            { token: auth.token, org },
          );
        }

        case 'datasets':
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/datasets${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );

        case 'commons': {
          const id = nonEmptyString(args.id);
          const base = id ? `/v1/zoo/commons/${encodeURIComponent(validateSegment(id, 'id'))}` : '/v1/zoo/commons';
          return await callZoo(
            action,
            'GET',
            `${base}${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );
        }

        case 'memory_banks': {
          const id = nonEmptyString(args.id);
          const base = id
            ? `/v1/zoo/memory-banks/${encodeURIComponent(validateSegment(id, 'id'))}`
            : '/v1/zoo/memory-banks';
          return await callZoo(
            action,
            'GET',
            `${base}${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );
        }

        case 'federated':
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/federated${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );

        case 'chain':
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/chain${qs({ org, include_private: includePrivate })}`,
            { token: auth.token, org },
          );

        case 'health':
          return await callZoo(action, 'GET', '/v1/zoo/health', { token: auth.token, org });

        default:
          return errEnvelope(action, 'INVALID_ARGS', `action must be one of: ${ZOO_ACTIONS.join(', ')}`);
      }
    } catch (e: any) {
      return errEnvelope(action, 'INVALID_ARGS', e?.message || 'invalid arguments');
    }
  },
};

export const zooTools: Tool[] = [zooTool];
