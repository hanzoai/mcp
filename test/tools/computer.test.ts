/**
 * computer against a stand-in holder of the seat on a real ZAP router, elected
 * by another process on a private XDG_RUNTIME_DIR. Nothing here touches a screen.
 */

import { describe, test, expect, beforeAll, afterAll } from '@jest/globals';
import { spawn, ChildProcess } from 'child_process';
import * as fs from 'fs';
import * as net from 'net';
import * as os from 'os';
import * as path from 'path';
import { computer, computerTool, native, once, MISSING } from '../../src/tools/computer.js';
import * as zap from '../../src/zap.js';

let dir: string;
let router: ChildProcess;
let holder: net.Socket;
let refuse = false;
const heard: Array<{ method: string; count: number; args: any }> = [];

/** The seat's payload: action, one parameter `args`, its JSON. */
function decode(p: Buffer) {
  let o = 0;
  const s = (n: number) => { const v = p.toString('utf8', o, o + n); o += n; return v; };
  const method = s(p.readUInt16LE((o += 2) - 2));
  const count = p.readUInt16LE((o += 2) - 2);
  expect(s(p.readUInt16LE((o += 2) - 2))).toBe('args');
  return { method, count, args: JSON.parse(s(p.readUInt32LE((o += 4) - 4))) };
}

const json = (r: any) => JSON.parse(r.content[0].text);

async function until(f: () => boolean, ms = 60_000) {
  const end = Date.now() + ms;
  while (!f()) {
    if (Date.now() > end) throw new Error('timed out');
    await new Promise((r) => setTimeout(r, 50));
  }
}

beforeAll(async () => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), 'seat-ts-'));
  const run = path.join(dir, 'run'), state = path.join(dir, 'state', 'zap'), home = path.join(dir, 'home');
  fs.mkdirSync(run, { mode: 0o700 });
  fs.mkdirSync(state, { recursive: true, mode: 0o700 });
  fs.mkdirSync(home);
  const port = await new Promise<number>((resolve) => {
    const s = net.createServer().listen(0, '127.0.0.1', () => { const p = (s.address() as net.AddressInfo).port; s.close(() => resolve(p)); });
  });
  fs.writeFileSync(path.join(state, 'pair'), `ws://127.0.0.1:${port}/#${'07'.repeat(32)}\n`, { mode: 0o600 });
  process.env.XDG_RUNTIME_DIR = run;
  router = spawn('uv', ['run', '--no-project', '--quiet', '--with', 'zapd==1.1.5', 'python', '-c',
    'import sys, zapd; zapd.embed(); sys.stdin.read()'], {
    env: { ...process.env, XDG_STATE_HOME: path.join(dir, 'state'), HOME: home },
    stdio: ['pipe', 'ignore', 'ignore'],
  });
  const sock = path.join(run, 'zap', 'zapd.sock');
  await until(() => fs.existsSync(sock));

  holder = net.connect(sock);
  await new Promise((r) => holder.once('connect', r));
  let buf: Buffer = Buffer.alloc(0);
  let welcomed = false;
  holder.on('data', (chunk: Buffer) => {
    let frames: zap.Frame[];
    [frames, buf] = zap.decodeFrames(Buffer.concat([buf, chunk]));
    for (const f of frames) {
      if (f.t === zap.WELCOME) welcomed = true;
      if (f.t !== zap.ROUTE) continue;
      const cmd = decode(f.payload);
      heard.push(cmd);
      const answer = refuse
        ? { ok: false, data: null, error: 'no permission for gedit' }
        : { ok: true, data: { echoed: cmd.method }, error: null };
      holder.write(zap.encodeFrame(zap.RESPONSE, '', f.from, Buffer.from(JSON.stringify(answer))));
    }
  });
  holder.write(zap.encodeFrame(zap.HELLO, 'desktop/computer', '', zap.encodeHello(zap.ROLE_PROVIDER, 'hanzo', [])));
  await until(() => welcomed);
}, 120_000);

afterAll(() => {
  zap.getSeat().close();
  holder?.destroy();
  router?.kill();
  fs.rmSync(dir, { recursive: true, force: true });
});

describe('computer asks the holder of the seat', () => {
  test('an action and its arguments reach it, and its envelope comes back', async () => {
    const r = await computerTool.handler({ action: 'click', x: 3, y: 4 });
    expect(heard.at(-1)).toEqual({ method: 'click', count: 1, args: { x: 3, y: 4 } });
    expect(json(r)).toMatchObject({ ok: true, data: { echoed: 'click' }, error: null });
    expect(r.isError).toBeUndefined();
    expect(zap.getSeat().id).toMatch(/^mcp\//);
  });

  test('its refusal is the answer, said once', async () => {
    refuse = true;
    const before = heard.length;
    const r = await computerTool.handler({ action: 'type', text: 'hi' });
    refuse = false;
    expect(r.isError).toBe(true);
    expect(json(r).error).toBe('no permission for gedit');
    expect(heard.length).toBe(before + 1);
  });

  test('a screenshot names a file, so no picture travels in the answer', async () => {
    await computerTool.handler({ action: 'screenshot', path: '/tmp/shot.png' });
    expect(heard.at(-1)!.args).toEqual({ name: '/tmp/shot.png' });
  });
});

describe('with no holder', () => {
  const script = (name: string, body: string) => {
    const file = path.join(dir, name);
    fs.writeFileSync(file, body, { mode: 0o755 });
    return file;
  };

  test('a script named hanzo-mcp is never run: it may be this package', () => {
    const scripts = path.join(dir, 'scripts'), binaries = path.join(dir, 'binaries');
    fs.mkdirSync(scripts);
    fs.mkdirSync(binaries);
    fs.writeFileSync(path.join(scripts, 'hanzo-mcp'), '#!/usr/bin/env node\n');
    fs.writeFileSync(path.join(binaries, 'hanzo-mcp'), Buffer.from([0x7f, 0x45, 0x4c, 0x46]));
    expect(native([scripts], 'hanzo-mcp')).toBeNull();
    expect(native([scripts, binaries], 'hanzo-mcp')).toBe(path.join(binaries, 'hanzo-mcp'));
  });

  test('one tools/call over stdio carries the action', async () => {
    const stand = script('stand-in', `#!${process.execPath}
const rl = require('readline').createInterface({ input: process.stdin });
rl.on('line', (l) => {
  const m = JSON.parse(l);
  if (m.id === 1) console.log(JSON.stringify({ jsonrpc: '2.0', id: 1, result: {} }));
  if (m.id === 2) console.log(JSON.stringify({ jsonrpc: '2.0', id: 2, result: { content: [{ type: 'text',
    text: JSON.stringify({ ok: true, data: { got: m.params, argv: process.argv.slice(2) }, error: null }) }] } }));
});
`);
    const a = await once(stand, { action: 'screen_size' });
    expect(a.data).toEqual({ got: { name: 'computer', arguments: { action: 'screen_size' } }, argv: ['--tools', 'computer'] });
  });

  test('an engine too old to answer the envelope is named', async () => {
    const old = script('old', `#!${process.execPath}
const rl = require('readline').createInterface({ input: process.stdin });
rl.on('line', (l) => { const m = JSON.parse(l); if (m.id) console.log(JSON.stringify({ id: m.id, result: { content: [{ text: '{"success":true}' }] } })); });
`);
    await expect(once(old, { action: 'info' })).rejects.toThrow('hanzo upgrade mcp');
  });

  test('nothing installed is one sentence', async () => {
    holder.destroy();
    await new Promise((r) => setTimeout(r, 200));
    const { PATH, HOME } = process.env;
    process.env.PATH = dir + '/nowhere';
    process.env.HOME = dir + '/nowhere';
    try {
      await expect(computer('info')).rejects.toThrow(MISSING);
    } finally {
      process.env.PATH = PATH;
      process.env.HOME = HOME;
    }
  });
});
