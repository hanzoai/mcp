/**
 * JSON-RPC E2E harness for the 13 HIP-0300 unified MCP tools
 * (hanzoai/mcp#73): spawns the built server exactly as a client would — real
 * stdio, real JSON-RPC framing, an isolated temp workspace — and for each
 * tool checks tools/list schema shape plus one happy-path and one
 * invalid-argument tools/call.
 *
 * Mirrors scripts/smoke-mcp.mjs's protocol plumbing, but as a `pnpm test`
 * suite with per-tool assertions instead of a single pass/fail script.
 */

import { describe, test, expect, beforeAll, afterAll } from '@jest/globals';
import { spawn, type ChildProcessWithoutNullStreams } from 'child_process';
import * as http from 'http';
import * as fs from 'fs/promises';
import * as os from 'os';
import * as path from 'path';

const REPO_ROOT = process.cwd();
const CLI = path.join(REPO_ROOT, 'dist', 'cli.js');

// The 13 canonical tools named in hanzoai/mcp#73 (a subset of the current
// 19-tool HIP-0300 surface — the others, e.g. browser/kai/tracker, are out of scope here).
const HIP0300_13 = [
  'fs', 'exec', 'code', 'git', 'fetch', 'workspace', 'computer',
  'think', 'memory', 'hanzo', 'plan', 'tasks', 'ui',
] as const;

describe('JSON-RPC E2E: HIP-0300 unified tools over stdio', () => {
  let child: ChildProcessWithoutNullStreams;
  let tmp: string;
  let localServer: http.Server;
  let localPort: number;
  let buf = '';
  let nextId = 2;
  const pending = new Map<number, { resolve: (v: any) => void; reject: (e: any) => void }>();

  function call(method: string, params?: unknown): Promise<any> {
    const id = method === 'initialize' ? 1 : nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (pending.delete(id)) reject(new Error(`${method} timed out`));
      }, 15000);
      pending.set(id, {
        resolve: (v) => { clearTimeout(timer); resolve(v); },
        reject: (e) => { clearTimeout(timer); reject(e); },
      });
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
  }

  function callTool(name: string, args: Record<string, unknown>) {
    return call('tools/call', { name, arguments: args });
  }

  beforeAll(async () => {
    await fs.access(CLI).catch(() => {
      throw new Error('dist/cli.js is missing — build the server (pnpm build) before running this suite.');
    });

    tmp = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-jsonrpc-e2e-'));

    // A local-only HTTP target so the `fetch` tool's happy path never depends
    // on real network egress being available in the test environment.
    localServer = http.createServer((_req, res) => {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true, from: 'local-e2e-server' }));
    });
    await new Promise<void>((resolve) => localServer.listen(0, '127.0.0.1', () => resolve()));
    localPort = (localServer.address() as any).port;

    child = spawn(process.execPath, [CLI, 'serve'], {
      stdio: ['pipe', 'pipe', 'inherit'],
      cwd: tmp,
      env: {
        ...process.env,
        // Keep per-tool JSON stores inside the isolated workspace instead of ~/.hanzo.
        MEMORY_PATH: path.join(tmp, 'memory.json'),
        TODO_PATH: path.join(tmp, 'todos.json'),
        PLAN_PATH: path.join(tmp, 'plans.json'),
      },
    });

    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk: string) => {
      buf += chunk;
      let i: number;
      while ((i = buf.indexOf('\n')) !== -1) {
        const line = buf.slice(0, i).trim();
        buf = buf.slice(i + 1);
        if (!line) continue;
        let msg: any;
        try { msg = JSON.parse(line); } catch { continue; }
        const slot = pending.get(msg.id);
        if (!slot) continue;
        pending.delete(msg.id);
        if (msg.error) slot.reject(new Error(`rpc ${msg.id} error: ${JSON.stringify(msg.error)}`));
        else slot.resolve(msg.result);
      }
    });

    const init = await call('initialize', {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'jsonrpc-e2e-test', version: '1.0' },
    });
    expect(init?.serverInfo?.name).toBe('hanzo-mcp');
  }, 30000);

  afterAll(async () => {
    child?.kill('SIGTERM');
    await new Promise<void>((resolve) => localServer ? localServer.close(() => resolve()) : resolve());
    if (tmp) await fs.rm(tmp, { recursive: true, force: true });
  });

  test('tools/list exposes all 13 HIP-0300 tools with valid JSON Schema', async () => {
    const list = await call('tools/list', {});
    expect(Array.isArray(list?.tools)).toBe(true);

    const byName = new Map<string, any>(list.tools.map((t: any) => [t.name, t]));
    for (const name of HIP0300_13) {
      const tool = byName.get(name);
      expect(tool).toBeDefined();
      expect(typeof tool.name).toBe('string');
      expect(typeof tool.description).toBe('string');
      expect(tool.description.length).toBeGreaterThan(0);
      expect(tool.inputSchema?.type).toBe('object');
      expect(typeof tool.inputSchema?.properties).toBe('object');
      expect(Array.isArray(tool.inputSchema?.required)).toBe(true);
    }
  });

  test('fs: write+read roundtrip (happy path), read of a missing file (invalid argument)', async () => {
    const file = path.join(tmp, 'e2e-probe.txt');
    const write = await callTool('fs', { action: 'write', uri: file, content: 'hip-0300 e2e' });
    expect(write.isError).toBeFalsy();

    const read = await callTool('fs', { action: 'read', uri: file });
    expect(read.isError).toBeFalsy();
    expect(read.content[0].text).toContain('hip-0300 e2e');

    const bad = await callTool('fs', { action: 'read', uri: path.join(tmp, 'does-not-exist.txt') });
    expect(bad.isError).toBe(true);
  });

  test('exec: echo (happy path), exec with no command (invalid argument)', async () => {
    const ok = await callTool('exec', { action: 'exec', command: 'echo hip0300-e2e' });
    expect(ok.isError).toBeFalsy();
    expect(ok.content[0].text).toContain('hip0300-e2e');

    const bad = await callTool('exec', { action: 'exec' });
    expect(bad.isError).toBe(true);
  });

  test('code: inline symbol scan (happy path), symbols with no path (invalid argument)', async () => {
    const ok = await callTool('code', { action: 'symbols', path: 'inline.py', text: 'def greet():\n    pass\n' });
    expect(ok.isError).toBeFalsy();
    expect(ok.content[0].text).toContain('greet');

    const bad = await callTool('code', { action: 'symbols' });
    expect(bad.isError).toBe(true);
  });

  test('git: status on this repo (happy path), checkout with no name/ref (invalid argument)', async () => {
    const ok = await callTool('git', { action: 'status', path: REPO_ROOT });
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('git', { action: 'checkout' });
    expect(bad.isError).toBe(true);
  });

  test('fetch: GET against a local server (happy path), get with no url (invalid argument)', async () => {
    const ok = await callTool('fetch', { action: 'get', url: `http://127.0.0.1:${localPort}/ping` });
    expect(ok.isError).toBeFalsy();
    expect(ok.content[0].text).toContain('local-e2e-server');

    const bad = await callTool('fetch', { action: 'get' });
    expect(bad.isError).toBe(true);
  });

  test('workspace: version (happy path), an unknown action (invalid argument)', async () => {
    const ok = await callTool('workspace', { action: 'version' });
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('workspace', { action: 'not-a-real-action' });
    expect(bad.isError).toBe(true);
  });

  test('computer: info (happy path), type with no text (invalid argument)', async () => {
    const ok = await callTool('computer', { action: 'info' });
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('computer', { action: 'type' });
    expect(bad.isError).toBe(true);
  });

  test('think: think (happy path), consensus with no question (invalid argument)', async () => {
    const ok = await callTool('think', { action: 'think', thought: 'evaluate trade-offs' });
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('think', { action: 'consensus' });
    expect(bad.isError).toBe(true);
  });

  test('memory: store (happy path), store with no value (invalid argument)', async () => {
    const ok = await callTool('memory', { action: 'store', key: 'e2e-key', value: 'e2e-value' });
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('memory', { action: 'store', key: 'e2e-key-2' });
    expect(bad.isError).toBe(true);
  });

  test('hanzo: resource listing (happy path), an unknown resource (invalid argument)', async () => {
    const ok = await callTool('hanzo', {});
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('hanzo', { resource: 'does-not-exist-xyz' });
    expect(bad.isError).toBe(true);
  });

  test('plan: create (happy path), create with no name/goal/steps (invalid argument)', async () => {
    const ok = await callTool('plan', { action: 'create', name: 'E2E Plan', goal: 'Verify plan tool', steps: [{ description: 'step one' }] });
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('plan', { action: 'create' });
    expect(bad.isError).toBe(true);
  });

  test('tasks: add (happy path), add with no content (invalid argument)', async () => {
    const ok = await callTool('tasks', { action: 'add', content: 'Verify tasks tool' });
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('tasks', { action: 'add' });
    expect(bad.isError).toBe(true);
  });

  test('ui: set_framework (happy path), set_framework with no framework (invalid argument)', async () => {
    const ok = await callTool('ui', { method: 'set_framework', framework: 'hanzo' });
    expect(ok.isError).toBeFalsy();

    const bad = await callTool('ui', { method: 'set_framework' });
    expect(bad.isError).toBe(true);
  });
});
