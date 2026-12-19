/**
 * Unit tests for canonical `coding` tool:
 *   - `start` accepts and forwards `budget_micro_usd` and `idempotency_key` verbatim to POST /v1/agent/coding
 *   - Rejects invalid `budget_micro_usd` (<= 0 or non-integer) without network calls
 *   - Rereads `HANZO_API_KEY_FILE` on atomic rotation and fails closed when missing, empty, or whitespace-only
 */

import { describe, test, expect, beforeAll, afterAll, beforeEach } from '@jest/globals';
import * as fs from 'node:fs';
import * as http from 'node:http';
import * as os from 'node:os';
import * as path from 'node:path';
import { AddressInfo } from 'node:net';
import { codingTool } from '../../src/tools/coding.js';

interface RecordedRequest {
  method: string;
  pathname: string;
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
        headers: req.headers,
        body,
      });
      const next = nextResponses.shift() ?? {
        status: 200,
        body: { sessionId: 'ses-1', branch: 'agent/ses-1' },
      };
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
  process.env.HANZO_API_KEY = 'sk-ts-coding';
});

describe('coding tool budget_micro_usd, idempotency_key, and credential file fail-closed', () => {
  test('schema advertises budget_micro_usd and idempotency_key', () => {
    expect(codingTool.inputSchema.properties.budget_micro_usd).toMatchObject({
      type: 'integer',
      minimum: 1,
    });
    expect(codingTool.inputSchema.properties.idempotency_key).toMatchObject({
      type: 'string',
    });
  });

  test('start forwards budget_micro_usd and idempotency_key verbatim to POST /v1/agent/coding', async () => {
    nextResponses = [{ body: { sessionId: 'ses-budget-1', branch: 'agent/ses-budget-1' } }];

    const res = await codingTool.handler({
      action: 'start',
      repo: 'hanzoai/mcp',
      prompt: 'wire budget cap',
      budget_micro_usd: 500000,
      idempotency_key: 'idem-coding-1',
    });
    expect(res.isError).toBeFalsy();
    const env = parseEnvelope(res);
    expect(env.ok).toBe(true);
    expect(env.data.session).toBe('ses-budget-1');

    expect(recorded).toHaveLength(1);
    expect(recorded[0].method).toBe('POST');
    expect(recorded[0].pathname).toBe('/v1/agent/coding');
    expect(recorded[0].headers['authorization']).toBe('Bearer sk-ts-coding');
    expect(recorded[0].headers['idempotency-key']).toBe('idem-coding-1');
    expect(JSON.parse(recorded[0].body)).toEqual({
      prompt: 'wire budget cap',
      repo: 'hanzoai/mcp',
      budget_micro_usd: 500000,
      idempotency_key: 'idem-coding-1',
    });
  });

  test('start rejects budget_micro_usd <= 0 or non-integer without issuing network calls', async () => {
    for (const bad of [0, -1, -500000, 12.5, '500', Number.NaN]) {
      const res = await codingTool.handler({
        action: 'start',
        repo: 'hanzoai/mcp',
        prompt: 'wire budget cap',
        budget_micro_usd: bad,
      });
      expect(res.isError).toBe(true);
      const env = parseEnvelope(res);
      expect(env.ok).toBe(false);
      expect(env.error.code).toBe('INVALID_ARGS');
      expect(env.error.message).toContain('budget_micro_usd');
    }
    expect(recorded).toHaveLength(0);
  });

  test('rereads HANZO_API_KEY_FILE on rotation and fails closed when empty or missing', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hanzo-coding-cred-'));
    try {
      const credFile = path.join(dir, 'run-credential');
      fs.writeFileSync(credFile, 'tok-coding-1\n');
      process.env.HANZO_API_KEY = 'sk-stale-must-not-be-used';
      process.env.HANZO_API_KEY_FILE = credFile;

      const r1 = await codingTool.handler({
        action: 'start',
        repo: 'hanzoai/mcp',
        prompt: 'step 1',
        budget_micro_usd: 100000,
      });
      expect(r1.isError).toBeFalsy();

      // Atomic rotation
      const nextFile = path.join(dir, 'run-credential.next');
      fs.writeFileSync(nextFile, 'tok-coding-2\n');
      fs.renameSync(nextFile, credFile);

      const r2 = await codingTool.handler({
        action: 'start',
        repo: 'hanzoai/mcp',
        prompt: 'step 2',
        budget_micro_usd: 100000,
      });
      expect(r2.isError).toBeFalsy();

      // Whitespace-only fails closed
      fs.writeFileSync(credFile, '   \n\t ');
      const rWs = await codingTool.handler({
        action: 'start',
        repo: 'hanzoai/mcp',
        prompt: 'step 3',
      });
      expect(rWs.isError).toBe(true);
      expect(parseEnvelope(rWs).error.code).toBe('NO_API_KEY');
      expect(parseEnvelope(rWs).error.message).toContain('empty');

      // Deleted credential file fails closed (never falls back to HANZO_API_KEY)
      fs.unlinkSync(credFile);
      const rMissing = await codingTool.handler({
        action: 'start',
        repo: 'hanzoai/mcp',
        prompt: 'step 4',
      });
      expect(rMissing.isError).toBe(true);
      expect(parseEnvelope(rMissing).error.code).toBe('NO_API_KEY');
      expect(parseEnvelope(rMissing).error.message).toContain('cannot read run credential file');

      expect(recorded).toHaveLength(2);
      expect(recorded[0].headers['authorization']).toBe('Bearer tok-coding-1');
      expect(recorded[1].headers['authorization']).toBe('Bearer tok-coding-2');
    } finally {
      delete process.env.HANZO_API_KEY_FILE;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
