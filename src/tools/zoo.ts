/**
 * zoo — First-class Hanzo Model Zoo MCP tool (HIP-0300).
 *
 * Mirrors `rust/src/tools/zoo_tool.rs` 1-to-1 across all 10 AI species
 * (`zen` 1-8, `kai`, `enso`, `sekai`, `jin`, `satori`, `zoo`, `search`,
 * `guard`, `agents`) via `/v1/zoo/*`:
 *
 *   overview          GET  /v1/zoo/overview
 *   families          GET  /v1/zoo/families
 *   family            GET  /v1/zoo/families/:family
 *   generation        GET  /v1/zoo/families/:family/generations/:gen
 *   update_generation PUT  /v1/zoo/families/:family/generations/:gen
 *   post_update       POST /v1/zoo/families/:family/generations/:gen/updates
 *   updates           GET  /v1/zoo/updates
 *   models            GET  /v1/zoo/models
 *   model             GET  /v1/zoo/models/:id
 *   runs              GET  /v1/zoo/runs
 *   datasets          GET  /v1/zoo/datasets
 *   commons           GET  /v1/zoo/commons or /v1/zoo/commons/:id
 *   memory_banks      GET  /v1/zoo/memory-banks or /v1/zoo/memory-banks/:id
 *   federated         GET  /v1/zoo/federated
 *   chain             GET  /v1/zoo/chain
 *   health            GET  /v1/zoo/health
 *   dashboard_url     local { dashboard_url, stream_url }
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

export const ZOO_SPECIES = [
  'zen',
  'kai',
  'enso',
  'sekai',
  'jin',
  'satori',
  'zoo',
  'search',
  'guard',
  'agents',
] as const;

export type ZooSpecies = (typeof ZOO_SPECIES)[number];

export const ZOO_ACTIONS = [
  'overview',
  'families',
  'family',
  'generation',
  'update_generation',
  'post_update',
  'updates',
  'models',
  'model',
  'runs',
  'datasets',
  'commons',
  'memory_banks',
  'federated',
  'chain',
  'health',
  'dashboard_url',
] as const;

export type ZooAction = (typeof ZOO_ACTIONS)[number];

const ZOO_ACTION_SET = new Set<string>(ZOO_ACTIONS);
const ORG_RE = /^[A-Za-z0-9._-]{1,128}$/;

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

function validateSegment(raw: unknown, field: string): string {
  const s = typeof raw === 'string' ? raw.trim() : '';
  if (!s) throw new Error(`${field} required`);
  if (
    s.length > 256 ||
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

function extractErrorMessage(body: unknown, text: string): string {
  if (body && typeof body === 'object') {
    const b = body as any;
    for (const c of [b?.error?.message, b?.message, b?.msg, b?.error]) {
      if (typeof c === 'string' && c.trim()) return c.trim();
    }
  }
  const t = text.trim();
  return t ? t.slice(0, 240) : 'request failed';
}

async function callZoo(
  action: string,
  method: 'GET' | 'PUT' | 'POST',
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

  let res: Response;
  try {
    res = await hanzoFetch(`${resolveHanzoApiBase()}${reqPath}`, {
      method,
      headers,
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
      parsed = { status: res.status, body: text };
    }
  }

  const refused = refusal(res.status, text);
  if (refused) return refused.result;

  if (res.ok) {
    return okEnvelope(action, parsed);
  }
  return errEnvelope(action, 'UPSTREAM', `${res.status}: ${extractErrorMessage(parsed, text)}`);
}

export const zooTool: Tool = {
  name: 'zoo',
  description:
    'Hanzo Model Zoo (/v1/zoo/*) across all 10 AI species (zen 1-8, kai, enso, sekai, jin, satori, zoo, search, guard, agents): overview, families, family, generation, update_generation (PUT), post_update (POST), updates, models, model, runs, datasets, commons, memory_banks, federated, chain, health, dashboard_url.',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...ZOO_ACTIONS],
        description:
          'Zoo action: overview | families | family | generation | update_generation | post_update | updates | models | model | runs | datasets | commons | memory_banks | federated | chain | health | dashboard_url',
      },
      species: {
        type: 'string',
        description: `AI species filter or family alias (${ZOO_SPECIES.join(', ')})`,
      },
      family: {
        type: 'string',
        description: 'Model family / species slug (e.g. zen, kai, enso, sekai, jin, satori, zoo, search, guard, agents)',
      },
      generation: {
        type: 'string',
        description: 'Generation identifier (e.g. zen7, zen8, kai-1)',
      },
      gen: {
        type: 'string',
        description: 'Alias for generation',
      },
      id: {
        type: 'string',
        description: 'Resource identifier (required for model; optional for commons and memory_banks)',
      },
      org: {
        type: 'string',
        description: 'Optional organization slug (forwarded as X-Org-Id header and query/body scope)',
      },
      include_private: {
        type: 'boolean',
        description: 'Include private/internal species, generations, models, runs, or updates (requires auth)',
      },
      q: {
        type: 'string',
        description: 'Free-text search query (families, models)',
      },
      status: {
        type: 'string',
        description: 'Model status filter (models)',
      },
      kind: {
        type: 'string',
        description: 'Update kind filter (updates) or update kind to post (post_update, e.g. milestone, gate, benchmark, release, blocker, note)',
      },
      study: {
        type: 'string',
        description: 'Study filter (runs)',
      },
      system: {
        type: 'string',
        description: 'System filter (runs)',
      },
      benchmark: {
        type: 'string',
        description: 'Benchmark filter (runs)',
      },
      limit: {
        type: 'integer',
        description: 'Maximum number of records to return (updates, runs)',
      },
      cursor: {
        type: 'string',
        description: 'Pagination cursor (runs)',
      },
      stage: {
        type: 'string',
        description: 'Generation lifecycle stage (update_generation)',
      },
      summary: {
        type: 'string',
        description: 'Generation summary text (update_generation)',
      },
      owner: {
        type: 'string',
        description: 'Generation owner handle/team (update_generation)',
      },
      visibility: {
        type: 'string',
        description: 'Visibility scope: public | private | internal (update_generation, post_update)',
      },
      bf16_gates_passed: {
        type: 'integer',
        description: 'Number of BF16 master gates passed (update_generation)',
      },
      quant_gates_passed: {
        type: 'integer',
        description: 'Number of quantized/QAT gates passed (update_generation)',
      },
      gate_total: {
        type: 'integer',
        description: 'Total gate checks in the release program (update_generation)',
      },
      gate_program: {
        type: 'string',
        description: 'Gate verification program identifier, e.g. hanzo-gate (update_generation)',
      },
      sha256_verified: {
        type: 'boolean',
        description: 'Whether release artifact SHA-256 checksums are verified (update_generation)',
      },
      blockers: {
        type: 'array',
        items: { type: 'string' },
        description: 'Active release blockers (update_generation)',
      },
      formats: {
        type: ['array', 'object'],
        items: {},
        description: 'Serving formats list or format map (update_generation)',
      },
      links: {
        type: 'object',
        description: 'Key-value reference links such as repo, hf, paper, dashboard (update_generation)',
      },
      notes: {
        type: 'string',
        description: 'Additional engineering notes (update_generation)',
      },
      title: {
        type: 'string',
        description: 'Status update headline (post_update)',
      },
      body: {
        type: 'string',
        description: 'Status update markdown/text body (post_update)',
      },
      metrics: {
        type: 'object',
        description: 'Structured metrics payload for the update (post_update)',
      },
      commit_sha: {
        type: 'string',
        description: 'Associated git commit SHA (post_update)',
      },
      receipt_url: {
        type: 'string',
        description: 'Verification receipt or Science artifact URL (post_update)',
      },
    },
    required: ['action'],
  },
  handler: async (args: Record<string, any> = {}): Promise<ToolResult> => {
    const action = typeof args?.action === 'string' ? args.action.trim() : '';
    if (!ZOO_ACTION_SET.has(action)) {
      return errEnvelope(action || 'unknown', 'INVALID_ARGS', `action must be one of: ${ZOO_ACTIONS.join(', ')}`);
    }

    if (action === 'dashboard_url') {
      const apiBase = resolveHanzoApiBase();
      return okEnvelope(action, {
        dashboard_url: `${apiBase}/v1/zoo/dashboard`,
        stream_url: `${apiBase}/v1/zoo/stream`,
      });
    }

    let org: string | undefined;
    let includePrivate: boolean | undefined;
    try {
      org = resolveOrg(args?.org);
      includePrivate = optionalBool(args?.include_private, 'include_private');
    } catch (e: any) {
      return errEnvelope(action, 'INVALID_ARGS', e.message);
    }

    const isWrite = action === 'update_generation' || action === 'post_update';
    const auth = resolveAuth(isWrite || includePrivate === true);
    if (!auth.ok) {
      return errEnvelope(action, auth.code, auth.message);
    }

    try {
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

        case 'generation': {
          const fam = validateSegment(args.family ?? args.species, 'family');
          const gen = validateSegment(args.generation ?? args.gen, 'generation');
          return await callZoo(
            action,
            'GET',
            `/v1/zoo/families/${encodeURIComponent(fam)}/generations/${encodeURIComponent(gen)}${qs({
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
          const stringFields = ['stage', 'summary', 'owner', 'visibility', 'gate_program', 'notes'] as const;
          for (const field of stringFields) {
            if (args[field] !== undefined) {
              if (typeof args[field] !== 'string') throw new Error(`${field} must be a string`);
              payload[field] = args[field];
            }
          }
          for (const field of ['bf16_gates_passed', 'quant_gates_passed', 'gate_total'] as const) {
            const val = optionalNonNegInt(args[field], field);
            if (val !== undefined) payload[field] = val;
          }
          const shaVerified = optionalBool(args.sha256_verified, 'sha256_verified');
          if (shaVerified !== undefined) payload.sha256_verified = shaVerified;
          if (args.blockers !== undefined) {
            if (!Array.isArray(args.blockers) || !args.blockers.every((x: unknown) => typeof x === 'string')) {
              throw new Error('blockers must be an array of strings');
            }
            payload.blockers = args.blockers;
          }
          if (args.formats !== undefined) {
            if (typeof args.formats !== 'object' || args.formats === null) {
              throw new Error('formats must be an array or object');
            }
            payload.formats = args.formats;
          }
          if (args.links !== undefined) {
            if (typeof args.links !== 'object' || args.links === null || Array.isArray(args.links)) {
              throw new Error('links must be an object');
            }
            payload.links = args.links;
          }
          const updateKeyCount = Object.keys(payload).filter((k) => k !== 'org').length;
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
          for (const field of ['kind', 'title', 'body', 'commit_sha', 'receipt_url', 'visibility'] as const) {
            const val = nonEmptyString(args[field]);
            if (val !== undefined) payload[field] = val;
          }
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
            `/v1/zoo/models/${encodeURIComponent(id)}${qs({ org, include_private: includePrivate })}`,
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
              system: nonEmptyString(args.system),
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
