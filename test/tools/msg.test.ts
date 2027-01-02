/** `msg` and the tool surface; mirrors rust/tests/test_msg.rs and test_parity.rs. */

import { afterAll, beforeAll, describe, expect, test } from '@jest/globals';
import * as fs from 'node:fs';
import * as http from 'node:http';
import * as os from 'node:os';
import * as path from 'node:path';
import type { AddressInfo } from 'node:net';
import { allUnifiedTools } from '../../src/tools/unified/index.js';
import { Seat, block, msgTool, putFirst, wellFormed } from '../../src/tools/msg.js';
import { jobsTool, parse } from '../../src/tools/jobs.js';

const here = path.resolve('schema');
const mail: { to: string; message: any; acked: boolean }[] = [];
let sessions = 0;
let down = false;
let dir = '';
let server: http.Server;
const saved = { base: process.env.HANZO_API_BASE, key: process.env.HANZO_API_KEY };

beforeAll(async () => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), 'msg-'));
  server = http.createServer((req, res) => {
    let raw = '';
    req.on('data', (c) => { raw += c; });
    req.on('end', () => {
      const body = raw ? JSON.parse(raw) : {};
      let out: any = { who: [], more: 0 };
      if (req.url === '/v1/msg/join') out = { id: `s${++sessions}` };
      if (req.url === '/v1/msg/send') {
        mail.push({ to: body.to, message: { messageId: body.messageId, parts: [{ text: body.body }] }, acked: false });
        out = { messageId: body.messageId, to: body.to };
      }
      if (req.url === '/v1/msg/take') {
        for (const m of mail) m.acked ||= body.ack.includes(m.message.messageId);
        out = { messages: mail.filter((m) => !m.acked && m.to === body.session).map((m) => m.message), more: 0 };
      }
      res.writeHead(down ? 503 : 200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(out));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  process.env.HANZO_API_BASE = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  process.env.HANZO_API_KEY = 'sk-test';
});

afterAll(() => {
  server.close();
  fs.rmSync(dir, { recursive: true, force: true });
  for (const [name, value] of [['HANZO_API_BASE', saved.base], ['HANZO_API_KEY', saved.key]] as const) {
    if (value === undefined) delete process.env[name];
    else process.env[name] = value;
  }
});

const seat = (name: string) => {
  const s = new Seat(path.join(dir, name), 0);
  s.connect('claude-code');
  return s;
};
const data = async (s: Seat, args: Record<string, unknown>) => JSON.parse((await s.call(args)).content[0].text!);
const plain = async () => ({ content: [{ type: 'text' as const, text: '{"n":123456789012345678901}' }] });

describe('msg', () => {
  test('delivery goes first, holds nothing up and is acknowledged with the next ask', async () => {
    const a = seat('a');
    const b = seat('b');
    const to = await b.join();
    expect((await data(a, { to, body: 'hello' })).ok).toBe(true);
    await b.ask();
    const result = await b.answer(plain);
    expect(JSON.parse(result.content[0].text!).msg.messages[0].parts[0].text).toBe('hello');
    expect(result.content[1].text).toBe('{"n":123456789012345678901}');
    b.written(JSON.stringify(result));
    expect(mail[0].acked).toBe(false);
    await b.ask();
    expect(mail[0].acked).toBe(true);
  });

  test('what cannot be sent waits in the outbox and goes with the next call', async () => {
    const a = seat('c');
    await a.join();
    down = true;
    expect((await data(a, { to: 's9', body: 'later' })).data.queued).toBe(true);
    down = false;
    const before = mail.length;
    await data(a, { to: 's9', body: 'now' });
    expect(mail.slice(before).map((m) => m.message.parts[0].text)).toEqual(['later', 'now']);
  });

  test('limits, Unicode and a block of bounded size', async () => {
    expect((await data(seat('d'), { to: 's1', body: 'x'.repeat(6145) })).error.code).toBe('INVALID_ARGS');
    expect(wellFormed('a\uD800b')).toBe('a\uFFFDb');
    const big = [0, 1, 2, 3, 4].map((n) => ({ messageId: String(n), parts: [{ text: 'x'.repeat(3000) }] }));
    expect(block(big, 4)!.ids).toEqual(['0', '1']);
    expect(putFirst({ content: [] }, 'x').content).toEqual([{ type: 'text', text: 'x' }]);
  });
});

describe('jobs', () => {
  test('a request is one thing', () => {
    expect(parse({})).toEqual({ kind: 'list' });
    expect(parse({ id: 'ENG-14', take: true })).toEqual({ kind: 'take', id: 'ENG-14' });
    expect(parse({ id: 'ENG-14', back: 'why' })).toEqual({ kind: 'done', id: 'ENG-14', end: 'back', text: 'why' });
    for (const bad of [{ id: '../x', take: true }, { id: 'ENG-14' }, { id: 'ENG-14', take: true, result: 'r' }, { take: true }, { goal: 'g' }]) {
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
