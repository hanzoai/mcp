import { afterAll, beforeAll, describe, expect, it } from '@jest/globals';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import { address, hanzoTool } from '../../src/tools/unified/hanzo.js';

const KMS = {
  name: 'kms',
  operations: [
    { operationId: 'kms.list', verb: 'list', kind: 'unary', does: 'List', method: 'GET', href: '/v1/kms' },
    { operationId: 'kms.rotate', verb: 'rotate', kind: 'job', method: 'POST', href: '/v1/kms/{id}' },
  ],
};

let server: http.Server;
let posted: any[] = [];

beforeAll(async () => {
  server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      const send = (status: number, value: unknown) => res.writeHead(status, { 'Content-Type': 'application/json' }).end(JSON.stringify(value));
      if (req.url === '/v1') return send(200, { capabilities: [{ name: 'kms', description: 'Secrets' }] });
      if (req.url === '/v1/kms') return send(200, KMS);
      if (req.url === '/v1/kms?verb=list') return send(200, { verb: 'list', in: { type: 'object' }, out: {} });
      if (req.url === '/v1/logs') return send(200, { name: 'logs', operations: [{ operationId: 'logs.tail', verb: 'tail', kind: 'stream', method: 'GET', href: '/v1/logs/tail' }] });
      if (req.url === '/v1/logs/tail') return res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end('data: {"n":1}\n\ndata: [DONE]\n\n');
      if (req.url === '/v1/vault') return send(410, { message: 'gone' });
      if (req.url === '/v1/mcp') {
        posted.push(JSON.parse(body).params);
        return send(200, { result: { content: [{ type: 'text', text: '{"id":"j1","state":"queued"}' }] } });
      }
      return send(404, {});
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  process.env.HANZO_API_URL = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  process.env.HANZO_API_KEY = 'sk-test';
});

afterAll(() => new Promise<void>((resolve) => server.close(() => resolve())));

const door = async (input: Record<string, unknown>) => {
  const res = await hanzoTool.handler(input);
  return { error: res.isError === true, body: JSON.parse(res.content[0].text!) };
};

describe('the door', () => {
  it('lists and describes what the cloud publishes', async () => {
    expect((await door({ action: 'list' })).body[0]).toEqual({ svc: 'kms', does: 'Secrets' });
    expect((await door({ action: 'describe', svc: 'kms' })).body[1].kind).toBe('job');
    expect((await door({ action: 'describe', svc: 'kms', verb: 'list' })).body.in.type).toBe('object');
  });

  it('returns a job by its id and refuses a verb the svc does not list', async () => {
    posted = [];
    expect((await door({ action: 'call', svc: 'kms', verb: 'rotate', args: { id: 'a' } })).body).toEqual({ id: 'j1' });
    expect((await door({ action: 'call', svc: 'kms', verb: 'post_iam_users' })).body.code).toBe('NOT_FOUND');
    expect(posted).toEqual([{ name: 'kms', arguments: { op: 'kms.rotate', input: { id: 'a' } } }]);
  });

  it('reads a null as or org as absent', async () => {
    expect((await door({ action: 'list', as: null, org: null })).error).toBe(false);
    expect((await door({ action: 'list', as: 7 })).body.code).toBe('INVALID_ARGS');
  });

  it('reports each stream event as progress', async () => {
    const seen: string[] = [];
    const res = await hanzoTool.handler({ action: 'call', svc: 'logs', verb: 'tail' }, { progress: (_, m) => seen.push(m) });
    expect(JSON.parse(res.content[0].text!)).toEqual({ events: [{ n: 1 }], truncated: false });
    expect(seen).toEqual(['{"n":1}', '[DONE]']);
  });

  it('answers a retired prefix as gone', async () => {
    expect((await door({ action: 'describe', svc: 'vault' })).body).toEqual({ code: 'GONE', why: 'gone' });
  });

  it('keeps an address on the cloud', () => {
    expect(address('/v1/kms/{id}', { id: 'a/../b?c' })).toBe('/v1/kms/a%2F..%2Fb%3Fc');
    for (const href of ['https://evil.test/v1/x', '//evil.test/x', '/v1//evil.test', '/v1/a/../b', '/v1/x?y', '/admin']) {
      expect(() => address(href, {})).toThrow();
    }
    expect(() => address('/v1/kms/{id}', { id: '..' })).toThrow();
  });
});
