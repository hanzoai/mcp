/**
 * Unit tests for canonical `msg` and `jobs` MCP tools (HIP-0300 Rust/TS parity).
 */

import { describe, test, expect, beforeAll, afterAll, beforeEach } from '@jest/globals';
import * as http from 'node:http';
import { AddressInfo } from 'node:net';
import { msgTool, MSG_ACTIONS } from '../../src/tools/msg.js';
import { jobsTool, JOBS_ACTIONS } from '../../src/tools/jobs.js';
import { CANONICAL_TOOL_NAMES, allUnifiedTools } from '../../src/tools/unified/index.js';

interface RecordedRequest {
  method: string;
  pathname: string;
  search: string;
  headers: http.IncomingHttpHeaders;
  body: string;
}

const KEYS = [
  'HANZO_API_BASE',
  'HANZO_API_KEY',
  'HANZO_API_KEY_FILE',
  'HANZO_USER_KEY',
  'API_KEY',
  'API_TOKEN',
  'HANZO_TOKEN',
  'HANZO_ORG',
];

let server: http.Server;
const recorded: RecordedRequest[] = [];
let nextResponses: Array<{ status?: number; body: unknown }> = [];
let saved: Record<string, string | undefined>;
let baseUrl: string;

const parseEnvelope = (r: { content: Array<{ text?: string }> }) => JSON.parse(r.content[0].text || '{}');

beforeAll(async () => {
  server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => {
      body += chunk;
    });
    req.on('end', () => {
      const parsed = new URL(req.url || '/', 'http://127.0.0.1');
      recorded.push({
        method: req.method || '',
        pathname: parsed.pathname,
        search: parsed.search,
        headers: req.headers,
        body,
      });
      const next = nextResponses.shift() ?? { status: 200, body: { ok: true } };
      res.writeHead(next.status ?? 200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(next.body));
    });
  });

  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address() as AddressInfo;
  baseUrl = `http://127.0.0.1:${addr.port}`;
  saved = Object.fromEntries(KEYS.map((k) => [k, process.env[k]]));
});

afterAll(async () => {
  for (const k of KEYS) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

beforeEach(() => {
  recorded.length = 0;
  nextResponses = [];
  for (const k of KEYS) delete process.env[k];
  process.env.HANZO_API_BASE = baseUrl;
  process.env.HANZO_API_KEY = 'sk-ts-msg-jobs';
  process.env.HANZO_ORG = 'acme';
});

describe('canonical msg and jobs registration', () => {
  test('registers msg and jobs in the 25-tool HIP-0300 surface with matching schemas', () => {
    expect(CANONICAL_TOOL_NAMES).toHaveLength(25);
    expect(allUnifiedTools).toHaveLength(25);
    expect(CANONICAL_TOOL_NAMES).toContain('msg');
    expect(CANONICAL_TOOL_NAMES).toContain('jobs');
    expect(msgTool.inputSchema.properties.action.enum).toEqual([...MSG_ACTIONS]);
    expect(jobsTool.inputSchema.properties.action.enum).toEqual([...JOBS_ACTIONS]);
  });
});

describe('msg tool', () => {
  test('routes send, inbox, read, reply, broadcast, ack (single & multi), and channels', async () => {
    nextResponses = [
      { body: { id: 'm-1' } },
      { body: { messages: [] } },
      { body: { messages: [] } },
      { body: { id: 'm-2' } },
      { body: { delivered: 4 } },
      { body: { id: 'm-1', acked: true } },
      { body: { id: 'm-2', acked: true } },
      { body: { channels: ['ops'] } },
    ];

    const sendRes = parseEnvelope(
      await msgTool.handler({
        action: 'send',
        to: 'agent-2',
        channel: 'ops',
        body: 'ship it',
        thread_id: 'thr-1',
        role: 'lead',
        from: 'agent-1',
        machine: 'node-a',
        metadata: { build: 1 },
      }),
    );
    expect(sendRes.ok).toBe(true);
    expect(sendRes.meta).toEqual({ tool: 'msg', action: 'send' });

    await msgTool.handler({
      action: 'inbox',
      channel: 'ops',
      to: 'agent-2',
      since: '2026-01-01T00:00:00Z',
      unread_only: true,
      limit: 20,
      thread_id: 'thr-1',
    });
    await msgTool.handler({ action: 'read', channel: 'ops' });
    await msgTool.handler({ action: 'reply', id: 'm-1', body: 'done', from: 'agent-2', role: 'worker' });
    await msgTool.handler({ action: 'broadcast', channel: 'ops', body: 'all green', machine: 'node-a' });
    const ackRes = parseEnvelope(await msgTool.handler({ action: 'ack', ids: ['m-1', 'm-2', 'm-1'] }));
    expect(ackRes.ok).toBe(true);
    expect(ackRes.data.count).toBe(2);
    expect(ackRes.data.acked).toEqual(['m-1', 'm-2']);
    await msgTool.handler({ action: 'channels' });

    expect(recorded).toHaveLength(8);
    expect(recorded[0].method).toBe('POST');
    expect(recorded[0].pathname).toBe('/v1/agents/msg');
    expect(recorded[0].headers['x-org-id']).toBe('acme');
    expect(JSON.parse(recorded[0].body)).toEqual({
      body: 'ship it',
      to: 'agent-2',
      channel: 'ops',
      thread_id: 'thr-1',
      role: 'lead',
      from: 'agent-1',
      machine: 'node-a',
      metadata: { build: 1 },
    });
    expect(recorded[1].pathname + recorded[1].search).toBe(
      '/v1/agents/msg?channel=ops&to=agent-2&since=2026-01-01T00%3A00%3A00Z&unread_only=true&limit=20&thread_id=thr-1',
    );
    expect(recorded[2].pathname + recorded[2].search).toBe('/v1/agents/msg?channel=ops');
    expect(recorded[3].pathname).toBe('/v1/agents/msg/m-1/reply');
    expect(recorded[4].pathname).toBe('/v1/agents/msg/broadcast');
    expect(recorded[5].pathname).toBe('/v1/agents/msg/m-1/ack');
    expect(recorded[6].pathname).toBe('/v1/agents/msg/m-2/ack');
    expect(recorded[7].pathname).toBe('/v1/agents/msg/channels');
  });

  test('returns SIGNED_OUT envelope with offline/local-mesh note when signed out', async () => {
    delete process.env.HANZO_API_KEY;
    const res = await msgTool.handler({ action: 'inbox' });
    expect(res.isError).toBe(true);
    const env = parseEnvelope(res);
    expect(env.ok).toBe(false);
    expect(env.error.code).toBe('SIGNED_OUT');
    expect(env.error.message).toContain('offline/local-mesh');
    expect(recorded).toHaveLength(0);
  });

  test('rejects invalid ids and arguments before making network calls', async () => {
    for (const bad of [
      { action: 'send' },
      { action: 'reply', id: '../escape', body: 'hi' },
      { action: 'ack', ids: ['ok', 'a/b'] },
      { action: 'inbox', limit: 0 },
      { action: 'send', body: 'hi', metadata: ['bad'] },
    ]) {
      const res = await msgTool.handler(bad);
      expect(res.isError).toBe(true);
      expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });
});

describe('jobs tool', () => {
  test('routes submit, status, list, logs, wait, cancel, and machines', async () => {
    nextResponses = [
      { body: { id: 'job-1', status: 'queued' } },
      { body: { id: 'job-1', status: 'running' } },
      { body: { jobs: [{ id: 'job-1' }] } },
      { body: { lines: ['ok'] } },
      { body: { id: 'job-1', status: 'done' } },
      { body: { id: 'job-1', status: 'canceled' } },
      { body: { machines: [{ name: 'worker-1' }] } },
    ];

    const sub = parseEnvelope(
      await jobsTool.handler({
        action: 'submit',
        command: 'make check',
        task: 'run checks',
        machine: 'worker-1',
        role: 'ci',
        repo: 'hanzoai/mcp',
        branch: 'main',
        env: { CI: '1' },
        namespace: 'builds',
        idempotency_key: 'idem-job-1',
        timeout_s: 600,
        wait: false,
      }),
    );
    expect(sub.ok).toBe(true);
    expect(sub.meta).toEqual({ tool: 'jobs', action: 'submit' });

    await jobsTool.handler({ action: 'status', id: 'job-1' });
    await jobsTool.handler({ action: 'list', status: 'running', machine: 'worker-1', role: 'ci', limit: 15 });
    await jobsTool.handler({ action: 'logs', id: 'job-1', tail: 100, since: '2026-01-01T00:00:00Z' });
    await jobsTool.handler({ action: 'wait', id: 'job-1', timeout_s: 120 });
    await jobsTool.handler({ action: 'cancel', id: 'job-1', reason: 'superseded' });
    await jobsTool.handler({ action: 'machines' });

    expect(recorded).toHaveLength(7);
    expect(recorded[0].method).toBe('POST');
    expect(recorded[0].pathname).toBe('/v1/jobs');
    expect(recorded[0].headers['idempotency-key']).toBe('idem-job-1');
    expect(recorded[0].headers['x-org-id']).toBe('acme');
    expect(JSON.parse(recorded[0].body)).toEqual({
      command: 'make check',
      task: 'run checks',
      machine: 'worker-1',
      role: 'ci',
      repo: 'hanzoai/mcp',
      branch: 'main',
      namespace: 'builds',
      env: { CI: '1' },
      idempotency_key: 'idem-job-1',
      timeout_s: 600,
      wait: false,
    });
    expect(recorded[1].pathname).toBe('/v1/jobs/job-1');
    expect(recorded[2].pathname + recorded[2].search).toBe('/v1/jobs?status=running&machine=worker-1&role=ci&limit=15');
    expect(recorded[3].pathname + recorded[3].search).toBe('/v1/jobs/job-1/logs?tail=100&since=2026-01-01T00%3A00%3A00Z');
    expect(recorded[4].method).toBe('POST');
    expect(recorded[4].pathname).toBe('/v1/jobs/job-1/wait');
    expect(JSON.parse(recorded[4].body)).toEqual({ timeout_s: 120 });
    expect(recorded[5].method).toBe('POST');
    expect(recorded[5].pathname).toBe('/v1/jobs/job-1/cancel');
    expect(JSON.parse(recorded[5].body)).toEqual({ reason: 'superseded' });
    expect(recorded[6].method).toBe('GET');
    expect(recorded[6].pathname).toBe('/v1/machines');
  });

  test('rejects invalid job ids and arguments before making network calls', async () => {
    for (const bad of [
      { action: 'submit' },
      { action: 'submit', command: 'echo ok', timeout_s: 0 },
      { action: 'submit', command: 'echo ok', env: ['bad'] },
      { action: 'status', id: '../bad' },
      { action: 'logs', id: 'job-1', tail: -1 },
      { action: 'list', limit: 0 },
    ]) {
      const res = await jobsTool.handler(bad);
      expect(res.isError).toBe(true);
      expect(parseEnvelope(res).error.code).toBe('INVALID_ARGS');
    }
    expect(recorded).toHaveLength(0);
  });
});
