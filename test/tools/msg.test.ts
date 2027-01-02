/** `msg`, `jobs` and the tool surface; mirrors rust/tests/test_msg.rs and test_parity.rs. */

import { afterAll, beforeAll, describe, expect, test } from '@jest/globals';
import * as fs from 'node:fs';
import * as http from 'node:http';
import * as path from 'node:path';
import type { AddressInfo } from 'node:net';
import { allUnifiedTools } from '../../src/tools/unified/index.js';
import { Seat, block, msgTool, putFirst, resolve, seat as mine, wellFormed } from '../../src/tools/msg.js';
import { clash, jobsTool, parse, view } from '../../src/tools/jobs.js';

const here = path.resolve('schema');
const QUEUE = '/v1/flows/engine/activities';
const streams: Record<string, any[]> = {};
const tasks: Record<string, any> = {};
let failing = 0;
let server: http.Server;
const saved = { base: process.env.HANZO_API_BASE, key: process.env.HANZO_API_KEY };

/** A stand-in for the bus and the queue: what the tools use of them, and no more. */
function serve(method: string, url: URL, body: any): [number, any] {
  const [, , , , name] = url.pathname.split('/');
  if (url.pathname === '/v1/mq/publish') {
    const [stream, to] = body.subject.split('.');
    if (!streams[stream]) return [200, { ok: true }];
    const all = streams[stream];
    const id = body.headers['Nats-Msg-Id'];
    if (!all.some((m) => m.id === id)) {
      const sequence = (all[all.length - 1]?.sequence ?? 0) + 1;
      const timestamp = new Date(Date.UTC(2027, 0, 1) + sequence).toISOString();
      all.push({ id, subject: `${stream}.${to}`, sequence, timestamp, data: Buffer.from(body.data).toString('base64') });
    }
    return [200, { ok: true, stream }];
  }
  if (url.pathname === '/v1/mq/stream') return [201, (streams[body.name] ??= [])];
  if (url.pathname.startsWith('/v1/mq/stream/')) {
    const all = streams[name];
    if (!all) return [404, { title: 'Not Found' }];
    if (url.pathname.endsWith('/purge')) {
      const same = all.filter((m) => m.subject === body.filter);
      streams[name] = all.filter((m) => m.subject !== body.filter || same.indexOf(m) >= same.length - body.keep);
      return [200, { purged: 0 }];
    }
    if (url.pathname.endsWith('/message')) {
      const [seq, limit] = ['seq', 'limit'].map((k) => Number(url.searchParams.get(k)));
      return [200, { messages: all.filter((m) => m.sequence >= seq).slice(0, limit) }];
    }
    return [200, { state: { last_seq: all[all.length - 1]?.sequence ?? 0 } }];
  }
  if (url.pathname === QUEUE && method === 'GET') return [200, { activities: Object.values(tasks), nextCursor: '' }];
  if (url.pathname === QUEUE) {
    const { activityId: id, activityType: type, input } = body;
    return [200, (tasks[id] = { execution: { workflowId: id, runId: id }, type, input, status: 'ACTIVITY_TASK_STATE_SCHEDULED', startTime: '2027-01-01T00:00:00Z' })];
  }
  if (url.pathname === `${QUEUE}/claim`) {
    const task = tasks[body.taskQueue];
    if (task.status !== 'ACTIVITY_TASK_STATE_SCHEDULED') return [204, undefined];
    const leaseExpiry = new Date(Date.now() + 3600000).toISOString();
    return [200, Object.assign(task, { status: 'ACTIVITY_TASK_STATE_STARTED', identity: 'person', leaseEpoch: 1, leaseToken: 't', leaseExpiry })];
  }
  const [, , , , , id, , verb] = url.pathname.split('/');
  if (body.leaseToken !== tasks[id].leaseToken) return [409, { error: 'stale lease' }];
  const closeTime = new Date().toISOString();
  if (verb === 'complete') Object.assign(tasks[id], { status: 'ACTIVITY_TASK_STATE_COMPLETED', result: body.result, closeTime });
  if (verb === 'fail') Object.assign(tasks[id], { status: 'ACTIVITY_TASK_STATE_FAILED', failureCause: body.cause, closeTime });
  if (verb === 'release') Object.assign(tasks[id], { status: 'ACTIVITY_TASK_STATE_SCHEDULED', lastBusyReason: body.reason });
  return [200, tasks[id]];
}

beforeAll(async () => {
  server = http.createServer((req, res) => {
    let raw = '';
    req.on('data', (c) => { raw += c; });
    req.on('end', () => {
      const down = failing > 0 && failing-- > 0;
      const [status, out] = down ? [503, {}] : serve(req.method!, new URL(req.url!, 'http://x'), raw ? JSON.parse(raw) : {});
      res.writeHead(status, { 'content-type': 'application/json' });
      res.end(out === undefined ? '' : JSON.stringify(out));
    });
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  process.env.HANZO_API_BASE = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  process.env.HANZO_API_KEY = 'sk-test';
});

afterAll(() => {
  server.close();
  for (const [name, value] of [['HANZO_API_BASE', saved.base], ['HANZO_API_KEY', saved.key]] as const) {
    if (value === undefined) delete process.env[name];
    else process.env[name] = value;
  }
});

const join = () => {
  const s = new Seat(0);
  s.connect('claude-code');
  return s;
};
const data = async (s: Seat, args: Record<string, unknown>) => JSON.parse((await s.call(args)).content[0].text!);
const plain = async () => ({ content: [{ type: 'text' as const, text: '{"n":123456789012345678901}' }] });

describe('msg', () => {
  test('a message goes first on a result, and again until that result was written out', async () => {
    const [a, b] = [join(), join()];
    const to = await b.join();
    expect((await data(a, {})).data.who.map((p: any) => p.id)).toContain(to);
    expect((await data(a, { to, body: 'hello' })).data.to).toBe(to);
    await b.ask(true);
    const cancelled = await b.answer(plain);
    await b.ask(true);
    const result = await b.answer(plain);
    expect(result.content).toEqual(cancelled.content);
    expect(JSON.parse(result.content[0].text!).msg.messages[0]).toMatchObject({ from: await a.join(), body: 'hello' });
    expect(result.content[1].text).toBe('{"n":123456789012345678901}');
    b.written(JSON.stringify(result));
    await b.ask(true);
    expect((await b.answer(plain)).content.length).toBe(1);
  });

  test('all reaches everyone but its sender, and one failed request is repeated', async () => {
    const [a, b] = [join(), join()];
    await Promise.all([a.join(), b.join()]);
    failing = 1;
    expect((await data(a, { to: 'all', body: 'hi' })).ok).toBe(true);
    await Promise.all([a.ask(true), b.ask(true)]);
    expect((await a.answer(plain)).content.length).toBe(1);
    expect(JSON.parse((await b.answer(plain)).content[0].text!).msg.messages[0].to).toBe('all');
  });

  test('limits, names, Unicode and a block of bounded size', async () => {
    expect((await data(join(), { to: 'all', body: 'x'.repeat(6145) })).error.code).toBe('INVALID_ARGS');
    expect((await data(join(), { to: 'nobody', body: 'x' })).error.code).toBe('NOT_FOUND');
    expect(resolve('web', ['web-1', 'api-1'])).toBe('web-1');
    expect(resolve('person-0a1b2c3d', [])).toBe('person-0a1b2c3d');
    expect(() => resolve('w', ['web-1', 'w-2'])).toThrow('could be');
    expect(wellFormed('a\uD800b')).toBe('a\uFFFDb');
    const big = [1, 2, 3, 4, 5].map((seq) => ({ name: 'me', seq, at: `t${seq}`, data: { from: 'x', body: 'x'.repeat(3000) } }));
    expect(block(big)).toMatchObject({ mark: 't2', next: 3 });
    expect(JSON.parse(block(big)!.text).msg.more).toBe(3);
    expect(putFirst({ content: [] }, 'x').content).toEqual([{ type: 'text', text: 'x' }]);
  });

  test('a server with no one reader has no messages', async () => {
    expect((await data(new Seat(), {})).ok).toBe(false);
  });
});

describe('jobs', () => {
  test('one holder, refused when another touches the same, and ended by its holder', async () => {
    const jobs = async (args: object) => JSON.parse((await jobsTool.handler(args)).content[0].text!);
    mine.connect('claude-code');
    const me = await mine.join();
    const first = (await jobs({ title: 'one', touches: ['sql-2'] })).data;
    const second = (await jobs({ title: 'two', touches: ['sql-2', 'x'] })).data;
    expect(first).toMatchObject({ state: 'open', from: me });
    expect((await jobs({ id: first.id, take: true })).data).toMatchObject({ state: 'taken', by: me });
    expect((await jobs({ id: first.id, take: true })).error).toEqual({ code: 'CONFLICT', message: `${me} has it.` });
    expect((await jobs({ id: second.id, take: true })).error.message).toContain('touches sql-2');
    expect((await data(mine, {})).data.who.find((p: any) => p.id === me).jobs).toEqual([first.id]);
    expect((await jobs({})).data.jobs.map((j: any) => j.state)).toEqual(['taken', 'open']);
    expect((await jobs({ id: first.id, result: 'done' })).data).toMatchObject({ state: 'done', by: me, note: 'done' });
    expect((await jobs({ id: second.id, take: true })).ok).toBe(true);
    expect((await jobs({ id: second.id, back: 'later' })).data).toMatchObject({ state: 'open', note: 'later' });
    expect((await jobs({ id: second.id, failed: 'x' })).error.code).toBe('CONFLICT');
    expect((await jobs({ id: 'job-none', take: true })).error.code).toBe('NOT_FOUND');
  });

  test('a lease that ran out holds nothing', () => {
    const task = { execution: { workflowId: 'a' }, input: { title: 't', touches: ['x'] }, status: 'ACTIVITY_TASK_STATE_STARTED', identity: 'p', leaseExpiry: '2027-01-01T01:00:00Z' };
    const [before, after] = ['2027-01-01T00:59:00Z', '2027-01-01T01:01:00Z'].map((t) => view(task, [], Date.parse(t)));
    expect([before.state, after.state]).toEqual(['taken', 'open']);
    const other = { ...after, id: 'b' };
    expect(clash(other, [before])).toBe(before);
    expect(clash(other, [after])).toBeUndefined();
  });

  test('a request is one thing', () => {
    expect(parse({})).toEqual({ kind: 'list' });
    expect(parse({ id: 'job-1', take: true })).toEqual({ kind: 'take', id: 'job-1' });
    expect(parse({ id: 'job-1', back: 'why' })).toEqual({ kind: 'end', id: 'job-1', end: 'back', text: 'why' });
    for (const bad of [{ id: '../x', take: true }, { id: 'job-1' }, { id: 'job-1', take: true, result: 'r' }, { take: true }, { goal: 'g' }]) {
      expect(() => parse(bad)).toThrow();
    }
  });
});

describe('parity', () => {
  test('jobs is listed with exactly the schema that defines it', () => {
    const schema = JSON.parse(fs.readFileSync(path.join(here, 'jobs.json'), 'utf-8'));
    expect(fs.readFileSync(path.resolve('src/tools/jobs.json'), 'utf-8')).toBe(fs.readFileSync(path.join(here, 'jobs.json'), 'utf-8'));
    expect(jobsTool.description).toBe(schema.description);
    expect(jobsTool.inputSchema).toEqual(schema.inputSchema);
  });

  test('msg is listed with exactly the schema that defines it', () => {
    const schema = JSON.parse(fs.readFileSync(path.join(here, 'msg.json'), 'utf-8'));
    expect(fs.readFileSync(path.resolve('src/tools/msg.json'), 'utf-8')).toBe(fs.readFileSync(path.join(here, 'msg.json'), 'utf-8'));
    expect(msgTool.description).toBe(schema.description);
    expect(msgTool.inputSchema).toEqual(schema.inputSchema);
  });

  test('the surface is the one schema/tools.json defines', () => {
    const schema = JSON.parse(fs.readFileSync(path.join(here, 'tools.json'), 'utf-8'));
    const absent: string[] = schema.absent.typescript;
    expect(allUnifiedTools.map((t) => t.name)).toEqual(schema.order.filter((n: string) => !absent.includes(n)));
    const wrong: string[] = [];
    for (const tool of allUnifiedTools) {
      const want = schema.differs.typescript[tool.name] ?? schema.tools[tool.name];
      const properties: Record<string, any> = tool.inputSchema.properties ?? {};
      const got = {
        actions: [...new Set<string>(properties.action?.enum ?? [])].sort(),
        params: Object.keys(properties).filter((k) => k !== 'action').sort(),
      };
      if (JSON.stringify(got) !== JSON.stringify({ actions: want.actions, params: want.params })) {
        wrong.push(`"${tool.name}": ${JSON.stringify(got)}`);
      }
    }
    expect(wrong).toEqual([]);
  });
});
