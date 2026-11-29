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
 *   candidates     GET/POST /v1/research/candidates (list, frontier, propose, qualify, retract)
 *   lineage        GET  /v1/research/evidence/:id/dependents | /v1/research/experiments[/:id]/versions
 *   evaluations    GET/POST /v1/research/evaluations | GET /v1/research/compare
 *   replicate      POST /v1/research/claims/:id/replicate | GET/POST /v1/research/claims
 *   evidence       GET/POST /v1/research/evidence[/:id]
 *   release_status GET  /v1/research/{decisions|commitments|standard}
 */

import { Tool, ToolResult } from '../types/index.js';
import { resolveHanzoToken } from './hanzo-auth.js';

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

async function jsonReq(
  path: string,
  key: string,
  method = 'GET',
  body?: unknown,
  idempotencyKey?: string,
): Promise<unknown> {
  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
    Accept: 'application/json',
    Authorization: `Bearer ${key}`,
  };
  if (idempotencyKey && method !== 'GET') {
    headers['Idempotency-Key'] = idempotencyKey;
  }
  const r = await fetch(`${apiBase()}${path}`, {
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
    'Hanzo Science & Research tool (/v1/research evidence & evolution plane + /v1/ask deep cited synthesis): ' +
    'studies, runs, start, status, ledger, artifacts, search, candidates, lineage, evaluations, replicate, evidence, release_status.',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...ACTIONS],
        default: 'search',
        description:
          'Research action: studies | runs | start | status | ledger | artifacts | search | candidates | lineage | evaluations | replicate | evidence | release_status',
      },
      query: { type: 'string', description: 'Question to research (action=search; alias: q)' },
      mode: {
        type: 'string',
        enum: ['research', 'deep'],
        default: 'research',
        description: 'Answer mode for action=search (research or retired deep)',
      },
      id: { type: 'string', description: 'Study, experiment, run, candidate, claim, or evidence ID' },
      op: {
        type: 'string',
        enum: ['list', 'propose', 'qualify', 'retract', 'compare'],
        description: 'Sub-operation for science actions (e.g. candidates qualify/retract/propose, evaluations compare)',
      },
      frontier: { type: 'boolean', description: 'Return frontier candidates (action=candidates)' },
      run_a: { type: 'string', description: 'First run ID for comparison (action=evaluations)' },
      run_b: { type: 'string', description: 'Second run ID for comparison (action=evaluations)' },
      benchmark: { type: 'string', description: 'Filter runs/ledger/evaluations by benchmark ID' },
      system: { type: 'string', description: 'Filter runs by system under test' },
      completion: { type: 'string', enum: ['complete', 'partial', 'inconsistent', 'unknown'] },
      project: { type: 'string', description: 'Project sub-scope' },
      sha256: { type: 'string', description: 'Content-addressed artifact SHA-256 (artifacts)' },
      content_b64: { type: 'string', description: 'Base64-encoded artifact bytes to upload (artifacts)' },
      kind: {
        type: 'string',
        description: 'Target kind for start/artifacts/lineage/release_status (study, experiment, run, snapshot, report, evidence, decisions, commitments, standard)',
      },
      idempotency_key: { type: 'string', description: 'Idempotency key header for mutating Research API requests' },
      body: { type: 'object', description: 'Payload for write actions (start, ledger, candidates, evaluations, replicate, evidence)' },
    },
  },
  handler: async (args: any = {}): Promise<ToolResult> => {
    const action = String(args.action || 'search').trim().toLowerCase();
    const key = token();
    if (!key) {
      return fail(action, 'NO_API_KEY', 'no API key: run `hanzo login` or set HANZO_API_KEY (pk-/sk-)');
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
          const op = String(args.op || '').trim().toLowerCase();
          const targetId = String(args.id ?? '').trim();
          if (op === 'qualify' || op === 'retract') {
            if (!targetId) return fail('candidates', 'INVALID_ARGS', `id required for candidates op=${op}`);
            return envelope(
              await jsonReq(
                `/v1/research/candidates/${encodeURIComponent(targetId)}/${op}`,
                key,
                'POST',
                args.body ?? {},
                idempotencyKey,
              ),
              'candidates',
            );
          }
          if (op === 'propose' || args.body) {
            return envelope(
              await jsonReq('/v1/research/candidates', key, 'POST', args.body ?? {}, idempotencyKey),
              'candidates',
            );
          }
          if (args.frontier) {
            return envelope(await jsonReq(`/v1/research/candidates/frontier${qstr}`, key), 'candidates');
          }
          return envelope(await jsonReq(`/v1/research/candidates${qstr}`, key), 'candidates');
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
          const r = await fetch(`${apiBase()}/v1/ask`, {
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
      return fail(action, 'UPSTREAM', e?.message || String(e));
    }
  },
};

export const researchTools: Tool[] = [researchTool];
