/**
 * computer hands every call to the native hanzo-mcp. A stand-in speaks its
 * stdio protocol here; nothing touches a screen. Which actions go to the seat is
 * the native side's to decide, and tested there.
 */

import { describe, test, expect, beforeAll, afterAll } from '@jest/globals';
import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { computerTool, Engine, native, MISSING } from '../../src/tools/computer.js';

let dir: string;
const script = (name: string, body: string) => {
  const file = path.join(dir, name);
  fs.writeFileSync(file, body, { mode: 0o755 });
  return file;
};

beforeAll(() => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), 'engine-ts-'));
});

afterAll(() => {
  fs.rmSync(dir, { recursive: true, force: true });
});

describe('computer asks the native engine', () => {
  test('a call reaches it, the answer comes back as given, and one process serves them all', async () => {
    const stand = script('stand-in', `#!${process.execPath}
const rl = require('readline').createInterface({ input: process.stdin });
rl.on('line', (l) => {
  const m = JSON.parse(l);
  if (m.id === undefined) return;
  const text = JSON.stringify({ pid: process.pid, argv: process.argv.slice(2), got: m.params });
  console.log(JSON.stringify({ jsonrpc: '2.0', id: m.id, result: { content: [{ type: 'text', text }], isError: false } }));
});
`);
    const engine = new Engine(stand);
    const read = async (args: Record<string, unknown>) => JSON.parse((await engine.call(args)).content[0].text!);
    const first = await read({ action: 'look' });
    const second = await read({ action: 'terminals', machine: 'all' });
    engine.close();
    expect(first.argv).toEqual(['--tools', 'computer']);
    expect(second.got).toEqual({ name: 'computer', arguments: { action: 'terminals', machine: 'all' } });
    expect(second.pid).toBe(first.pid);
    expect(engine.ended).toBe(true);
  });

  test('an engine that exits is said, not waited for', async () => {
    const gone = script('gone', `#!${process.execPath}\n`);
    await expect(new Engine(gone).call({ action: 'info' })).rejects.toThrow('exited without answering');
  });

  test('a script named hanzo-mcp is never run: it may be this package', () => {
    const scripts = path.join(dir, 'scripts'), binaries = path.join(dir, 'binaries');
    fs.mkdirSync(scripts);
    fs.mkdirSync(binaries);
    fs.writeFileSync(path.join(scripts, 'hanzo-mcp'), '#!/usr/bin/env node\n');
    fs.writeFileSync(path.join(binaries, 'hanzo-mcp'), Buffer.from([0x7f, 0x45, 0x4c, 0x46]));
    expect(native([scripts], 'hanzo-mcp')).toBeNull();
    expect(native([scripts, binaries], 'hanzo-mcp')).toBe(path.join(binaries, 'hanzo-mcp'));
  });

  test('with none installed, one sentence says how to get it', async () => {
    const { PATH, HOME } = process.env;
    process.env.PATH = path.join(dir, 'nowhere');
    process.env.HOME = path.join(dir, 'nowhere');
    try {
      const r = await computerTool.handler({ action: 'info' });
      expect(r).toEqual({ content: [{ type: 'text', text: MISSING }], isError: true });
    } finally {
      process.env.PATH = PATH;
      process.env.HOME = HOME;
    }
  });

  test('the schema names another computer and its terminals', () => {
    const properties = (computerTool.inputSchema as any).properties;
    expect(properties.action.enum).toEqual(expect.arrayContaining(['terminals', 'read', 'send', 'start', 'gimp']));
    expect(Object.keys(properties)).toEqual(expect.arrayContaining(['machine', 'id', 'gimp_action']));
  });
});
