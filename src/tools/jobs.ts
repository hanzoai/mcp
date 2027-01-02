/**
 * jobs — Org-wide durable background jobs tool (HIP-0300).
 *
 * Mirrors `rust/src/tools/jobs_tool.rs` 1-to-1 over `/v1/jobs` and `/v1/machines`:
 *   submit    POST /v1/jobs
 *   status    GET  /v1/jobs/{id}
 *   list      GET  /v1/jobs
 *   logs      GET  /v1/jobs/{id}/logs
 *   wait      POST /v1/jobs/{id}/wait
 *   cancel    POST /v1/jobs/{id}/cancel
 *   machines  GET  /v1/machines
 */

import { Tool, ToolResult } from '../types/index.js';
import {
  applyHanzoOrgHeader,
  hanzoFetch,
  NO_KEY,
  requireHanzoToken,
  resolveHanzoApiBase,
  SignedOut,
} from './hanzo-auth.js';
import { refusal } from './refusal.js';

export const JOBS_ACTIONS = [
  'submit',
  'status',
  'list',
  'logs',
  'wait',
  'cancel',
  'machines',
] as const;

export type JobsAction = (typeof JOBS_ACTIONS)[number];

const ID_RE = /^[A-Za-z0-9._:-]+$/;

function apiBase(): string {
  return resolveHanzoApiBase();
}

function said(v: unknown): string | undefined {
  if (typeof v !== 'string') return undefined;
  const trimmed = v.trim();
  return trimmed ? trimmed : undefined;
}

function jobIdOf(args: any): string {
  const s = said(args?.id ?? args?.job_id ?? args?.jobId);
  if (!s) throw new Error('id required');
  if (!ID_RE.test(s) || /^\.+$/.test(s)) {
    throw new Error(`id "${s}" is not a valid job identifier`);
  }
  return s;
}

function positiveInt(field: string, raw: unknown): number | undefined {
  if (raw === undefined || raw === null) return undefined;
  if (typeof raw !== 'number' || !Number.isInteger(raw) || raw <= 0) {
    throw new Error(`${field} must be a positive integer (> 0)`);
  }
  return raw;
}

function envelope(data: unknown, action: string): ToolResult {
  return {
    content: [
      {
        type: 'text',
        text: JSON.stringify(
          { ok: true, data, error: null, meta: { tool: 'jobs', action } },
          null,
          2,
        ),
      },
    ],
  };
}

function fail(action: string, code: string, message: string): ToolResult {
  return {
    content: [
      {
        type: 'text',
        text: JSON.stringify(
          { ok: false, data: null, error: { code, message }, meta: { tool: 'jobs', action } },
          null,
          2,
        ),
      },
    ],
    isError: true,
  };
}

export const jobsTool: Tool = {
  name: 'jobs',
  description:
    'Org-wide durable background jobs across all workers and machines in your organization (/v1/jobs and /v1/machines): submit, status, list, logs, wait, cancel, machines.',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...JOBS_ACTIONS],
        description: 'Job action: submit | status | list | logs | wait | cancel | machines',
      },
      id: {
        type: 'string',
        description: 'Job identifier (status, logs, wait, cancel; aliases: job_id, jobId)',
      },
      command: {
        type: 'string',
        description: 'Shell or binary command to execute (submit)',
      },
      task: {
        type: 'string',
        description: 'High-level task specification for a worker (submit)',
      },
      machine: {
        type: 'string',
        description: 'Target worker machine name (submit, list)',
      },
      role: {
        type: 'string',
        description: 'Target worker role (submit, list)',
      },
      repo: {
        type: 'string',
        description: 'Repository slug or URL for the job (submit)',
      },
      branch: {
        type: 'string',
        description: 'Git branch for the job (submit)',
      },
      env: {
        type: 'object',
        description: 'Environment variables map passed to the job (submit)',
      },
      namespace: {
        type: 'string',
        description: 'Job queue namespace (submit)',
      },
      idempotency_key: {
        type: 'string',
        description: 'Idempotency key for deduplicated job submission (submit)',
      },
      timeout_s: {
        type: 'integer',
        minimum: 1,
        description: 'Timeout in seconds (submit, wait)',
      },
      wait: {
        type: 'boolean',
        description: 'Block submit until the job finishes (submit)',
      },
      status: {
        type: 'string',
        description: 'Filter listed jobs by status (list)',
      },
      limit: {
        type: 'integer',
        minimum: 1,
        description: 'Maximum jobs to return (list)',
      },
      tail: {
        type: 'integer',
        minimum: 1,
        description: 'Number of trailing log lines to return (logs)',
      },
      since: {
        type: 'string',
        description: 'Timestamp or log cursor to read logs after (logs)',
      },
      reason: {
        type: 'string',
        description: 'Optional cancellation reason (cancel)',
      },
    },
    required: ['action'],
  },
  handler: async (args: any = {}): Promise<ToolResult> => {
    const action = String(args?.action || '').trim().toLowerCase();
    if (!JOBS_ACTIONS.includes(action as JobsAction)) {
      return fail(action, 'INVALID_ARGS', `action must be one of: ${JOBS_ACTIONS.join(', ')}`);
    }

    try {
      let method = 'GET';
      let urlPath = '';
      let body: Record<string, unknown> | undefined;
      const extraHeaders: Record<string, string> = {};
      const rawTimeout = args.timeout_s ?? args.timeoutSeconds ?? args.timeout_seconds;

      switch (action) {
        case 'submit': {
          const command = said(args.command);
          const task = said(args.task);
          if (!command && !task) {
            return fail(action, 'INVALID_ARGS', 'command or task required');
          }
          method = 'POST';
          urlPath = '/v1/jobs';
          body = {};
          for (const [k, v] of [
            ['command', command],
            ['task', task],
            ['machine', said(args.machine)],
            ['role', said(args.role)],
            ['repo', said(args.repo)],
            ['branch', said(args.branch)],
            ['namespace', said(args.namespace)],
          ] as const) {
            if (v) body[k] = v;
          }
          if (args.env !== undefined && args.env !== null) {
            if (typeof args.env !== 'object' || Array.isArray(args.env)) {
              return fail(action, 'INVALID_ARGS', 'env must be a JSON object');
            }
            body.env = args.env;
          }
          const idem = said(args.idempotency_key ?? args.idempotencyKey);
          if (idem) {
            body.idempotency_key = idem;
            extraHeaders['Idempotency-Key'] = idem;
          }
          const timeoutS = positiveInt('timeout_s', rawTimeout);
          if (timeoutS !== undefined) body.timeout_s = timeoutS;
          if (args.wait !== undefined) {
            if (typeof args.wait !== 'boolean') {
              return fail(action, 'INVALID_ARGS', 'wait must be a boolean');
            }
            body.wait = args.wait;
          }
          break;
        }
        case 'status': {
          const id = jobIdOf(args);
          urlPath = `/v1/jobs/${id}`;
          break;
        }
        case 'list': {
          const params: string[] = [];
          for (const [k, v] of [
            ['status', said(args.status)],
            ['machine', said(args.machine)],
            ['role', said(args.role)],
          ] as const) {
            if (v) params.push(`${k}=${encodeURIComponent(v)}`);
          }
          const limit = positiveInt('limit', args.limit);
          if (limit !== undefined) params.push(`limit=${limit}`);
          const qs = params.length > 0 ? `?${params.join('&')}` : '';
          urlPath = `/v1/jobs${qs}`;
          break;
        }
        case 'logs': {
          const id = jobIdOf(args);
          const params: string[] = [];
          const tail = positiveInt('tail', args.tail);
          if (tail !== undefined) params.push(`tail=${tail}`);
          const since = said(args.since);
          if (since) params.push(`since=${encodeURIComponent(since)}`);
          const qs = params.length > 0 ? `?${params.join('&')}` : '';
          urlPath = `/v1/jobs/${id}/logs${qs}`;
          break;
        }
        case 'wait': {
          const id = jobIdOf(args);
          method = 'POST';
          urlPath = `/v1/jobs/${id}/wait`;
          body = {};
          const timeoutS = positiveInt('timeout_s', rawTimeout);
          if (timeoutS !== undefined) body.timeout_s = timeoutS;
          break;
        }
        case 'cancel': {
          const id = jobIdOf(args);
          method = 'POST';
          urlPath = `/v1/jobs/${id}/cancel`;
          const reason = said(args.reason);
          body = reason ? { reason } : {};
          break;
        }
        case 'machines': {
          urlPath = '/v1/machines';
          break;
        }
      }

      const auth = requireHanzoToken();
      if (!auth.ok) {
        return fail(action, auth.error === NO_KEY ? 'SIGNED_OUT' : 'NO_API_KEY', auth.error);
      }

      const resp = await hanzoFetch(`${apiBase()}${urlPath}`, {
        method,
        headers: applyHanzoOrgHeader({
          'Content-Type': 'application/json',
          Accept: 'application/json',
          Authorization: `Bearer ${auth.token}`,
          ...extraHeaders,
        }),
        body: body !== undefined ? JSON.stringify(body) : undefined,
      });
      const raw = await resp.text();
      const refused = refusal(resp.status, raw);
      if (refused) return refused.result;
      if (!resp.ok) {
        return fail(action, 'UPSTREAM', `${resp.status}: ${raw.slice(0, 300)}`);
      }
      const parsed = raw ? JSON.parse(raw) : {};
      return envelope(parsed, action);
    } catch (e: any) {
      return fail(
        action,
        e instanceof SignedOut ? 'SIGNED_OUT' : 'INVALID_ARGS',
        e?.message || String(e),
      );
    }
  },
};

export const jobsTools: Tool[] = [jobsTool];
