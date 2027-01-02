/**
 * msg — Org-wide inter-agent messaging tool (HIP-0300).
 *
 * Mirrors `rust/src/tools/msg_tool.rs` 1-to-1 over `/v1/agents/msg`:
 *   send       POST /v1/agents/msg
 *   inbox      GET  /v1/agents/msg
 *   read       GET  /v1/agents/msg
 *   reply      POST /v1/agents/msg/{id}/reply
 *   broadcast  POST /v1/agents/msg/broadcast
 *   ack        POST /v1/agents/msg/{id}/ack
 *   channels   GET  /v1/agents/msg/channels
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

export const MSG_ACTIONS = [
  'send',
  'inbox',
  'read',
  'reply',
  'broadcast',
  'ack',
  'channels',
] as const;

export type MsgAction = (typeof MSG_ACTIONS)[number];

const ID_RE = /^[A-Za-z0-9._:-]+$/;

function apiBase(): string {
  return resolveHanzoApiBase();
}

function said(v: unknown): string | undefined {
  if (typeof v !== 'string') return undefined;
  const trimmed = v.trim();
  return trimmed ? trimmed : undefined;
}

function validateId(field: string, raw: unknown): string {
  const s = said(raw);
  if (!s) throw new Error(`${field} required`);
  if (!ID_RE.test(s) || /^\.+$/.test(s)) {
    throw new Error(`${field} "${s}" is not a valid identifier`);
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

function validateMetadata(raw: unknown): Record<string, unknown> | undefined {
  if (raw === undefined || raw === null) return undefined;
  if (typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('metadata must be a JSON object');
  }
  return raw as Record<string, unknown>;
}

function envelope(data: unknown, action: string): ToolResult {
  return {
    content: [
      {
        type: 'text',
        text: JSON.stringify(
          { ok: true, data, error: null, meta: { tool: 'msg', action } },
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
          { ok: false, data: null, error: { code, message }, meta: { tool: 'msg', action } },
          null,
          2,
        ),
      },
    ],
    isError: true,
  };
}

async function sendRequest(
  action: string,
  key: string,
  method: string,
  urlPath: string,
  body?: Record<string, unknown>,
): Promise<{ ok: true; data: unknown } | { ok: false; result: ToolResult }> {
  const resp = await hanzoFetch(`${apiBase()}${urlPath}`, {
    method,
    headers: applyHanzoOrgHeader({
      'Content-Type': 'application/json',
      Accept: 'application/json',
      Authorization: `Bearer ${key}`,
    }),
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const raw = await resp.text();
  const refused = refusal(resp.status, raw);
  if (refused) return { ok: false, result: refused.result };
  if (!resp.ok) {
    return {
      ok: false,
      result: fail(action, 'UPSTREAM', `${resp.status}: ${raw.slice(0, 300)}`),
    };
  }
  const parsed = raw ? JSON.parse(raw) : {};
  return { ok: true, data: parsed };
}

export const msgTool: Tool = {
  name: 'msg',
  description:
    'Org-wide inter-agent messaging across all agents, local CLI sessions, cloud /v1/dev cells, and machines in your organization (/v1/agents/msg): send, inbox, read, reply, broadcast, ack, channels.',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...MSG_ACTIONS],
        description: 'Messaging action: send | inbox | read | reply | broadcast | ack | channels',
      },
      id: {
        type: 'string',
        description: 'Message ID for reply or ack (aliases: message_id, msg_id)',
      },
      ids: {
        type: 'array',
        items: { type: 'string' },
        description: 'Multiple message IDs to acknowledge (ack)',
      },
      to: {
        type: 'string',
        description: 'Recipient agent, session, or machine (send, inbox, read)',
      },
      channel: {
        type: 'string',
        description: 'Org channel name (send, inbox, read, broadcast)',
      },
      body: {
        type: 'string',
        description: 'Message body (send, reply, broadcast; aliases: text, message)',
      },
      thread_id: {
        type: 'string',
        description: 'Thread identifier (send, inbox, read, reply)',
      },
      role: {
        type: 'string',
        description: 'Agent role metadata (send, reply, broadcast)',
      },
      from: {
        type: 'string',
        description: 'Sender identifier (send, reply, broadcast)',
      },
      machine: {
        type: 'string',
        description: 'Origin or target machine identifier (send, reply, broadcast)',
      },
      metadata: {
        type: 'object',
        description: 'Structured metadata object attached to the message (send, reply, broadcast)',
      },
      since: {
        type: 'string',
        description: 'Timestamp or cursor to filter messages after (inbox, read)',
      },
      unread_only: {
        type: 'boolean',
        description: 'Only return unacknowledged messages (inbox, read)',
      },
      limit: {
        type: 'integer',
        minimum: 1,
        description: 'Maximum number of messages to return (inbox, read)',
      },
    },
    required: ['action'],
  },
  handler: async (args: any = {}): Promise<ToolResult> => {
    const action = String(args?.action || '').trim().toLowerCase();
    if (!MSG_ACTIONS.includes(action as MsgAction)) {
      return fail(action, 'INVALID_ARGS', `action must be one of: ${MSG_ACTIONS.join(', ')}`);
    }

    try {
      const requests: Array<{ target?: string; method: string; urlPath: string; body?: Record<string, unknown> }> = [];
      const text = said(args.body ?? args.text ?? args.message);
      const threadId = said(args.thread_id ?? args.threadId);
      const idRaw = args.id ?? args.message_id ?? args.msg_id;

      switch (action) {
        case 'send': {
          if (!text) return fail(action, 'INVALID_ARGS', 'body required');
          const body: Record<string, unknown> = { body: text };
          for (const [k, v] of [
            ['to', said(args.to)],
            ['channel', said(args.channel)],
            ['thread_id', threadId],
            ['role', said(args.role)],
            ['from', said(args.from)],
            ['machine', said(args.machine)],
          ] as const) {
            if (v) body[k] = v;
          }
          const metadata = validateMetadata(args.metadata);
          if (metadata !== undefined) body.metadata = metadata;
          requests.push({ method: 'POST', urlPath: '/v1/agents/msg', body });
          break;
        }
        case 'inbox':
        case 'read': {
          const params: string[] = [];
          for (const [k, v] of [
            ['channel', said(args.channel)],
            ['to', said(args.to)],
            ['since', said(args.since)],
          ] as const) {
            if (v) params.push(`${k}=${encodeURIComponent(v)}`);
          }
          const unreadOnly = args.unread_only !== undefined ? args.unread_only : args.unreadOnly;
          if (unreadOnly !== undefined) {
            if (typeof unreadOnly !== 'boolean') {
              return fail(action, 'INVALID_ARGS', 'unread_only must be a boolean');
            }
            params.push(`unread_only=${unreadOnly}`);
          }
          const limit = positiveInt('limit', args.limit);
          if (limit !== undefined) params.push(`limit=${limit}`);
          if (threadId) params.push(`thread_id=${encodeURIComponent(threadId)}`);
          const qs = params.length > 0 ? `?${params.join('&')}` : '';
          requests.push({ method: 'GET', urlPath: `/v1/agents/msg${qs}` });
          break;
        }
        case 'reply': {
          const target = said(idRaw)
            ? validateId('id', idRaw)
            : validateId('id or thread_id', threadId);
          if (!text) return fail(action, 'INVALID_ARGS', 'body required');
          const body: Record<string, unknown> = { body: text };
          for (const [k, v] of [
            ['thread_id', threadId],
            ['from', said(args.from)],
            ['role', said(args.role)],
            ['machine', said(args.machine)],
          ] as const) {
            if (v) body[k] = v;
          }
          const metadata = validateMetadata(args.metadata);
          if (metadata !== undefined) body.metadata = metadata;
          requests.push({ target, method: 'POST', urlPath: `/v1/agents/msg/${target}/reply`, body });
          break;
        }
        case 'broadcast': {
          if (!text) return fail(action, 'INVALID_ARGS', 'body required');
          const body: Record<string, unknown> = { body: text };
          for (const [k, v] of [
            ['channel', said(args.channel)],
            ['from', said(args.from)],
            ['role', said(args.role)],
            ['machine', said(args.machine)],
          ] as const) {
            if (v) body[k] = v;
          }
          const metadata = validateMetadata(args.metadata);
          if (metadata !== undefined) body.metadata = metadata;
          requests.push({ method: 'POST', urlPath: '/v1/agents/msg/broadcast', body });
          break;
        }
        case 'ack': {
          const targets: string[] = [];
          if (said(idRaw)) {
            targets.push(validateId('id', idRaw));
          }
          if (args.ids !== undefined) {
            if (!Array.isArray(args.ids)) {
              return fail(action, 'INVALID_ARGS', 'ids must be an array of strings');
            }
            for (const raw of args.ids) {
              const id = validateId('ids', raw);
              if (!targets.includes(id)) targets.push(id);
            }
          }
          if (targets.length === 0) {
            return fail(action, 'INVALID_ARGS', 'id or ids required');
          }
          for (const target of targets) {
            requests.push({
              target,
              method: 'POST',
              urlPath: `/v1/agents/msg/${target}/ack`,
              body: {},
            });
          }
          break;
        }
        case 'channels': {
          requests.push({ method: 'GET', urlPath: '/v1/agents/msg/channels' });
          break;
        }
      }

      const auth = requireHanzoToken();
      if (!auth.ok) {
        if (auth.error === NO_KEY) {
          return fail(
            action,
            'SIGNED_OUT',
            `${auth.error} (offline/local-mesh fallback unavailable without org credentials)`,
          );
        }
        return fail(action, 'NO_API_KEY', auth.error);
      }

      if (requests.length === 1) {
        const req = requests[0];
        const res = await sendRequest(action, auth.token, req.method, req.urlPath, req.body);
        if (!res.ok) return res.result;
        return envelope(res.data, action);
      }

      const acked: string[] = [];
      const results: unknown[] = [];
      for (const req of requests) {
        const res = await sendRequest(action, auth.token, req.method, req.urlPath, req.body);
        if (!res.ok) return res.result;
        if (req.target) acked.push(req.target);
        results.push(res.data);
      }
      return envelope({ acked, count: acked.length, results }, action);
    } catch (e: any) {
      return fail(
        action,
        e instanceof SignedOut ? 'SIGNED_OUT' : 'INVALID_ARGS',
        e?.message || String(e),
      );
    }
  },
};

export const msgTools: Tool[] = [msgTool];
