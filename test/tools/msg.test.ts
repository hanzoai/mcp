/** `msg` and the tool surface; mirrors rust/tests/test_msg.rs and test_parity.rs. */

import { afterEach, beforeEach, describe, expect, test } from '@jest/globals';
import { spawnSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { allUnifiedTools } from '../../src/tools/unified/index.js';
import { Peer, Seat, Store, kindOf, nameOf, parseAddress, route } from '../../src/tools/msg.js';

const here = path.resolve('schema');
let dir = '';
let store: Store;

beforeEach(() => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), 'msg-'));
  store = new Store(path.join(dir, 'msg'));
});
afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

const peer = (name: string, id: string, pid = process.pid): Peer =>
  ({ name, id, kind: 'claude', host: 'here', pid, cwd: '/tmp', state: 'idle', since: 1 });
const message = (n: number, to: string) => ({
  id: `${1798761700000 + n}-${n.toString(16).padStart(8, '0')}`,
  from: 'alpha-claude', to, body: 'x', time: n, mode: 'unknown' as const,
});
const code = (run: () => unknown) => {
  try {
    run();
  } catch (e: any) {
    return e.code;
  }
  return 'ok';
};

describe('msg', () => {
  test('an address cannot name a path', () => {
    for (const bad of ['', '../x', 'a/b', '.hidden', '..', 'A-b', 'a b', 'a@', '@host', 'a@../h', 'x\0y']) {
      expect(code(() => parseAddress(bad))).toBe('INVALID_ARGS');
    }
    expect(parseAddress('ENG-14').kind).toBe('task');
    expect(nameOf('/w/Sky Fall', kindOf('claude-code@2.1'))).toBe('sky-fall-claude');
    expect(nameOf('/', kindOf(''))).toBe('root-agent');
  });

  test('routing refuses what it cannot deliver', () => {
    const live = [peer('a-claude', '00000001'), peer('a-claude', '00000002')];
    const refused = (to: string) => code(() => route(parseAddress(to), live, [], 'here'));
    expect(refused('a-claude')).toBe('AMBIGUOUS');
    expect(refused('c-claude')).toBe('NOT_FOUND');
    expect(refused('a-claude@elsewhere')).toBe('UNREACHABLE');
    expect(refused('00000002')).toBe('ok');
  });

  test('a dead recipient leaves the list and its mail waits', () => {
    const gone = spawnSync('true').pid;
    store.join(peer('b-agy', '00000003', gone));
    expect(store.who()).toEqual([]);
    store.put('b-agy', message(1, 'b-agy'));
    const back = peer('b-agy', '00000004');
    store.join(back);
    // Waiting until marked delivered, so a result never written out loses nothing.
    expect(store.waiting(back).messages).toHaveLength(1);
    expect(store.waiting(back).messages).toHaveLength(1);
    store.delivered('b-agy', store.waiting(back).messages[0].id);
    expect(store.waiting(back).messages).toHaveLength(0);
  });

  test('the limits hold and the files are private', () => {
    for (let n = 0; n < 100; n++) store.put('b-agy', message(n, 'b-agy'));
    expect(code(() => store.put('b-agy', message(100, 'b-agy')))).toBe('FULL');
    const box = path.join(dir, 'msg', 'box', 'b-agy');
    expect(fs.statSync(box).mode & 0o777).toBe(0o700);
    const file = fs.readdirSync(box).find((f) => f.endsWith('.json'))!;
    expect(fs.statSync(path.join(box, file)).mode & 0o777).toBe(0o600);
    const seat = new Seat(store);
    const sent = seat.call('claude', { to: 'b-agy', body: 'x'.repeat(16385) });
    expect(JSON.parse(sent.content[0].text!).error.code).toBe('INVALID_ARGS');
    seat.leave();
  });

  test('records of all three servers are read', () => {
    const me = peer('omega-agy', '0000000a');
    store.join(me);
    for (const server of ['rust', 'typescript', 'python']) {
      const text = fs.readFileSync(path.join(here, 'msg', `${server}.json`), 'utf-8');
      fs.writeFileSync(path.join(dir, 'msg', 'box', 'omega-agy', `${JSON.parse(text).messageId}.json`), text);
    }
    expect(store.waiting(me).messages.map((m) => m.from)).toEqual(['alpha-claude', 'beta-agy', 'gamma-dev']);
  });

  test('delivery adds a block, bounded, and waits for the write', () => {
    const seat = new Seat(store);
    const me = seat.join('claude-code');
    for (let n = 0; n < 12; n++) store.put(me.name, message(n, me.name));
    const result = seat.deliver({ content: [{ type: 'text', text: '{"kept":1}' }] });
    expect(result.content[0].text).toBe('{"kept":1}');
    const carried = JSON.parse(result.content[1].text!).msg;
    expect([carried.messages.length, carried.more]).toEqual([10, 2]);
    expect(store.waiting(me).more).toBe(2);
    seat.written(JSON.stringify(result));
    expect(store.waiting(me).messages).toHaveLength(2);
    seat.leave();
  });

  test('the shipped definition is the one in schema/', () => {
    const copy = fs.readFileSync(path.resolve('src/tools/msg.json'), 'utf-8');
    expect(copy).toBe(fs.readFileSync(path.join(here, 'msg.json'), 'utf-8'));
  });
});

describe('parity', () => {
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
