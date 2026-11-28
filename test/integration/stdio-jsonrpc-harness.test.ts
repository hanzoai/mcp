/**
 * Automated JSON-RPC 2.0 E2E harness over real stdio against `dist/cli.js serve`.
 *
 * Exercises the 13 HIP-0300 unified tools named in issue #73:
 *   fs, exec, code, git, fetch, workspace, computer, think, memory, hanzo, plan, tasks, ui
 *
 * All execution happens inside an isolated temporary git repository with isolated
 * HOME, XDG dirs, state-file paths (MEMORY_PATH, PLAN_PATH, TODO_PATH, HANZO_SKILLS_DIR),
 * stripped credentials, and an ephemeral loopback HTTP fixture on 127.0.0.1.
 */

import { describe, test, expect, beforeAll, afterAll, jest } from '@jest/globals';
import { ChildProcessWithoutNullStreams, spawn, execFileSync } from 'node:child_process';
import * as fs from 'node:fs/promises';
import * as http from 'node:http';
import { AddressInfo } from 'node:net';
import * as os from 'node:os';
import * as path from 'node:path';

jest.setTimeout(30000);

const TARGET_UNIFIED_TOOLS = [
  'fs',
  'exec',
  'code',
  'git',
  'fetch',
  'workspace',
  'computer',
  'think',
  'memory',
  'hanzo',
  'plan',
  'tasks',
  'ui',
] as const;

const REPO_ROOT = process.cwd();
const CLI_PATH = path.join(REPO_ROOT, 'dist', 'cli.js');
const RPC_TIMEOUT_MS = 8000;

interface JsonRpcResponse {
  jsonrpc: '2.0';
  id: number | string | null;
  result?: any;
  error?: { code: number; message: string; data?: unknown };
}

interface PendingRpc {
  method: string;
  resolve: (msg: JsonRpcResponse) => void;
  reject: (err: Error) => void;
  timer: NodeJS.Timeout;
}

class StdioJsonRpcClient {
  readonly stdoutLines: string[] = [];
  readonly invalidStdoutLines: Array<{ line: string; reason: string }> = [];
  readonly stderrChunks: string[] = [];
  private buffer = '';
  private nextId = 1;
  private pending = new Map<number | string, PendingRpc>();
  private exited = false;
  private exitInfo = '';

  constructor(private readonly child: ChildProcessWithoutNullStreams) {
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');

    child.stdout.on('data', (chunk: string) => {
      this.buffer += chunk;
      let nl: number;
      while ((nl = this.buffer.indexOf('\n')) !== -1) {
        const line = this.buffer.slice(0, nl).trim();
        this.buffer = this.buffer.slice(nl + 1);
        if (!line) continue;
        this.handleStdoutLine(line);
      }
    });

    child.stderr.on('data', (chunk: string) => {
      this.stderrChunks.push(chunk);
    });

    child.on('exit', (code, signal) => {
      this.exited = true;
      this.exitInfo = `code=${code}, signal=${signal}`;
      if (this.buffer.trim()) {
        this.handleStdoutLine(this.buffer.trim());
        this.buffer = '';
      }
      for (const [id, entry] of this.pending.entries()) {
        clearTimeout(entry.timer);
        this.pending.delete(id);
        entry.reject(
          new Error(
            `Server exited (${this.exitInfo}) while awaiting ${entry.method} (id=${id}). stderr:\n${this.stderrChunks.join('')}`,
          ),
        );
      }
    });
  }

  private handleStdoutLine(line: string) {
    this.stdoutLines.push(line);
    let parsed: any;
    try {
      parsed = JSON.parse(line);
    } catch (err: any) {
      this.invalidStdoutLines.push({ line, reason: `Invalid JSON: ${err?.message || err}` });
      return;
    }

    if (!parsed || typeof parsed !== 'object' || parsed.jsonrpc !== '2.0') {
      this.invalidStdoutLines.push({ line, reason: 'Missing jsonrpc: "2.0" envelope' });
      return;
    }

    const id = parsed.id;
    if (id !== undefined && id !== null && this.pending.has(id)) {
      const slot = this.pending.get(id)!;
      clearTimeout(slot.timer);
      this.pending.delete(id);
      slot.resolve(parsed as JsonRpcResponse);
    }
  }

  request(method: string, params?: unknown, timeoutMs = RPC_TIMEOUT_MS): Promise<JsonRpcResponse> {
    if (this.exited) {
      return Promise.reject(new Error(`Cannot send ${method}: server already exited (${this.exitInfo})`));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({
      jsonrpc: '2.0',
      id,
      method,
      ...(params !== undefined ? { params } : {}),
    });

    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.has(id)) {
          this.pending.delete(id);
          reject(
            new Error(
              `JSON-RPC request ${method} (id=${id}) timed out after ${timeoutMs}ms.\nstderr:\n${this.stderrChunks.join('')}`,
            ),
          );
        }
      }, timeoutMs);

      this.pending.set(id, { method, resolve, reject, timer });
      this.child.stdin.write(payload + '\n');
    });
  }

  async requestChunked(
    method: string,
    params: unknown,
    chunkCount = 4,
    timeoutMs = RPC_TIMEOUT_MS,
  ): Promise<JsonRpcResponse> {
    if (this.exited) {
      throw new Error(`Cannot send chunked ${method}: server already exited (${this.exitInfo})`);
    }
    const id = this.nextId++;
    const wire = Buffer.from(
      JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n',
      'utf8',
    );
    const step = Math.max(1, Math.ceil(wire.length / chunkCount));

    const responsePromise = new Promise<JsonRpcResponse>((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.has(id)) {
          this.pending.delete(id);
          reject(new Error(`Chunked JSON-RPC ${method} (id=${id}) timed out after ${timeoutMs}ms`));
        }
      }, timeoutMs);
      this.pending.set(id, { method, resolve, reject, timer });
    });

    for (let offset = 0; offset < wire.length; offset += step) {
      const slice = wire.subarray(offset, Math.min(wire.length, offset + step));
      this.child.stdin.write(slice);
      await new Promise((r) => setTimeout(r, 15));
    }

    return responsePromise;
  }

  writeRawBatch(messages: Array<Record<string, unknown>>, timeoutMs = RPC_TIMEOUT_MS): Promise<JsonRpcResponse[]> {
    const ids: number[] = [];
    const promises: Promise<JsonRpcResponse>[] = [];
    const lines: string[] = [];

    for (const msg of messages) {
      const id = this.nextId++;
      ids.push(id);
      const method = String(msg.method || 'batch');
      promises.push(
        new Promise<JsonRpcResponse>((resolve, reject) => {
          const timer = setTimeout(() => {
            if (this.pending.has(id)) {
              this.pending.delete(id);
              reject(new Error(`Batched JSON-RPC ${method} (id=${id}) timed out after ${timeoutMs}ms`));
            }
          }, timeoutMs);
          this.pending.set(id, { method, resolve, reject, timer });
        }),
      );
      lines.push(JSON.stringify({ jsonrpc: '2.0', id, ...msg }));
    }

    this.child.stdin.write(lines.join('\n') + '\n');
    return Promise.all(promises);
  }

  notify(method: string, params?: unknown): void {
    if (this.exited) {
      throw new Error(`Cannot send notification ${method}: server already exited (${this.exitInfo})`);
    }
    const payload = JSON.stringify({
      jsonrpc: '2.0',
      method,
      ...(params !== undefined ? { params } : {}),
    });
    this.child.stdin.write(payload + '\n');
  }

  async shutdown(): Promise<void> {
    for (const [, entry] of this.pending.entries()) {
      clearTimeout(entry.timer);
    }
    this.pending.clear();

    if (this.exited) return;

    await new Promise<void>((resolve) => {
      const forceKill = setTimeout(() => {
        try {
          this.child.kill('SIGKILL');
        } catch {
          // ignore
        }
        resolve();
      }, 2000);

      this.child.once('exit', () => {
        clearTimeout(forceKill);
        resolve();
      });

      try {
        this.child.stdin.end();
        this.child.kill('SIGTERM');
      } catch {
        clearTimeout(forceKill);
        resolve();
      }
    });
  }
}

describe('HIP-0300 Unified Tools — Stdio JSON-RPC E2E Harness', () => {
  let tmpRoot = '';
  let repoDir = '';
  let realRepoDir = '';
  let homeDir = '';
  let memoryPath = '';
  let planPath = '';
  let todoPath = '';
  let skillsDir = '';

  let httpServer: http.Server | undefined;
  let baseUrl = '';
  let child: ChildProcessWithoutNullStreams | undefined;
  let rpc: StdioJsonRpcClient;
  let listedTools: any[] = [];

  async function callToolRaw(name: string, args: unknown): Promise<JsonRpcResponse> {
    return rpc.request('tools/call', { name, arguments: args });
  }

  async function callToolSuccess(name: string, args: Record<string, unknown>) {
    const resp = await callToolRaw(name, args);
    expect(resp.error).toBeUndefined();
    expect(resp.result).toBeDefined();
    expect(Array.isArray(resp.result.content)).toBe(true);
    expect(resp.result.content.length).toBeGreaterThan(0);
    expect(resp.result.isError).toBeFalsy();
    return resp.result;
  }

  async function expectInvalidRejected(name: string, args: unknown) {
    const resp = await callToolRaw(name, args);
    if (resp.error) {
      expect(typeof resp.error.code).toBe('number');
      expect(typeof resp.error.message).toBe('string');
      return;
    }
    expect(resp.result).toBeDefined();
    expect(resp.result.isError).toBe(true);
    const firstText = resp.result.content?.[0]?.text;
    if (typeof firstText === 'string' && firstText.trim().startsWith('{')) {
      const parsed = JSON.parse(firstText);
      if ('ok' in parsed) {
        expect(parsed.ok).toBe(false);
      }
    }
  }

  beforeAll(async () => {
    tmpRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'hanzo-mcp-e2e-'));
    repoDir = path.join(tmpRoot, 'repo');
    homeDir = path.join(tmpRoot, 'home');
    const stateDir = path.join(tmpRoot, 'state');
    memoryPath = path.join(stateDir, 'memory.json');
    planPath = path.join(stateDir, 'plans.json');
    todoPath = path.join(stateDir, 'todos.json');
    skillsDir = path.join(stateDir, 'skills');

    await fs.mkdir(path.join(repoDir, 'src'), { recursive: true });
    await fs.mkdir(homeDir, { recursive: true });
    await fs.mkdir(stateDir, { recursive: true });

    await fs.writeFile(
      path.join(repoDir, 'package.json'),
      JSON.stringify({ name: 'e2e-fixture', version: '1.0.0' }, null, 2),
      'utf8',
    );
    await fs.writeFile(
      path.join(repoDir, 'tsconfig.json'),
      JSON.stringify({ compilerOptions: { target: 'ES2022' } }, null, 2),
      'utf8',
    );
    await fs.writeFile(path.join(repoDir, 'notes.txt'), 'hello-e2e-fixture\nline-two\n', 'utf8');
    await fs.writeFile(
      path.join(repoDir, 'src', 'sample.ts'),
      [
        'export interface GreetingConfig {',
        '  prefix: string;',
        '}',
        '',
        'export function greet(name: string, config?: GreetingConfig): string {',
        '  const prefix = config?.prefix ?? "Hello";',
        '  return `${prefix}, ${name}!`;',
        '}',
        '',
      ].join('\n'),
      'utf8',
    );

    execFileSync('git', ['init'], { cwd: repoDir, stdio: 'ignore' });
    execFileSync('git', ['config', 'user.email', 'e2e@example.com'], { cwd: repoDir, stdio: 'ignore' });
    execFileSync('git', ['config', 'user.name', 'E2E Runner'], { cwd: repoDir, stdio: 'ignore' });
    execFileSync('git', ['add', '.'], { cwd: repoDir, stdio: 'ignore' });
    execFileSync('git', ['commit', '-m', 'initial fixture'], { cwd: repoDir, stdio: 'ignore' });
    realRepoDir = await fs.realpath(repoDir);

    httpServer = http.createServer((req, res) => {
      if (req.url === '/ok') {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ status: 'ok', fixture: 'loopback-e2e' }));
        return;
      }
      if (req.url === '/text') {
        res.writeHead(200, { 'Content-Type': 'text/plain' });
        res.end('plain-text-body');
        return;
      }
      res.writeHead(404, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: 'not found' }));
    });
    await new Promise<void>((resolve) => httpServer!.listen(0, '127.0.0.1', resolve));
    const addr = httpServer.address() as AddressInfo;
    baseUrl = `http://127.0.0.1:${addr.port}`;

    const env: NodeJS.ProcessEnv = { ...process.env };
    for (const secretVar of [
      'HANZO_API_KEY',
      'HANZO_USER_KEY',
      'API_KEY',
      'API_TOKEN',
      'HANZO_TOKEN',
      'OPENAI_API_KEY',
      'HANZO_ORG',
      'GITHUB_TOKEN',
      'GITHUB_PERSONAL_ACCESS_TOKEN',
      'DISPLAY',
      'WAYLAND_DISPLAY',
      'HANZO_MCP_NATIVE',
      'JEST_WORKER_ID',
    ]) {
      delete env[secretVar];
    }
    env.HOME = homeDir;
    env.XDG_CONFIG_HOME = path.join(tmpRoot, 'xdg-config');
    env.XDG_DATA_HOME = path.join(tmpRoot, 'xdg-data');
    env.MEMORY_PATH = memoryPath;
    env.PLAN_PATH = planPath;
    env.TODO_PATH = todoPath;
    env.HANZO_SKILLS_DIR = skillsDir;
    env.HANZO_UI_PATH = path.join(tmpRoot, 'nonexistent-ui-repo');
    env.HANZO_AUTH_CLI = '0';

    child = spawn(process.execPath, [CLI_PATH, 'serve'], {
      cwd: repoDir,
      env,
      stdio: ['pipe', 'pipe', 'pipe'],
    });

    rpc = new StdioJsonRpcClient(child);
  });

  afterAll(async () => {
    try {
      if (rpc) await rpc.shutdown();
      else if (child && !child.killed) child.kill('SIGKILL');
    } finally {
      if (httpServer) {
        await new Promise<void>((resolve) => httpServer!.close(() => resolve()));
      }
      if (tmpRoot) {
        await fs.rm(tmpRoot, { recursive: true, force: true });
      }
    }
  });

  test('completes initialize (2025-06-18) and notifications/initialized handshake', async () => {
    const initResp = await rpc.request('initialize', {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'stdio-jsonrpc-harness', version: '1.0.0' },
    });

    expect(initResp.error).toBeUndefined();
    expect(initResp.result?.protocolVersion).toBe('2025-06-18');
    expect(initResp.result?.serverInfo?.name).toBe('hanzo-mcp');
    expect(typeof initResp.result?.serverInfo?.version).toBe('string');
    expect(initResp.result?.capabilities?.tools).toBeDefined();

    rpc.notify('notifications/initialized');
  });

  test('tools/list validates all 13 unified tools and full schema shape', async () => {
    const listResp = await rpc.request('tools/list', {});
    expect(listResp.error).toBeUndefined();
    expect(Array.isArray(listResp.result?.tools)).toBe(true);

    listedTools = listResp.result.tools;
    const byName = new Map<string, any>(listedTools.map((t) => [t.name, t]));
    expect(byName.size).toBe(listedTools.length);

    for (const requiredTool of TARGET_UNIFIED_TOOLS) {
      expect(byName.has(requiredTool)).toBe(true);
    }

    const validJsonSchemaTypes = new Set(['string', 'number', 'integer', 'boolean', 'object', 'array', 'null']);
    for (const tool of listedTools) {
      expect(typeof tool.name).toBe('string');
      expect(tool.name.length).toBeGreaterThan(0);
      expect(typeof tool.description).toBe('string');
      expect(tool.description.trim().length).toBeGreaterThan(0);

      const schema = tool.inputSchema;
      expect(schema).toBeDefined();
      expect(typeof schema).toBe('object');
      expect(schema.type).toBe('object');
      expect(schema.properties).toBeDefined();
      expect(typeof schema.properties).toBe('object');
      expect(Array.isArray(schema.properties)).toBe(false);
      expect(Object.keys(schema.properties).length).toBeGreaterThan(0);

      if (schema.required !== undefined) {
        expect(Array.isArray(schema.required)).toBe(true);
        for (const reqProp of schema.required) {
          expect(typeof reqProp).toBe('string');
          expect(Object.prototype.hasOwnProperty.call(schema.properties, reqProp)).toBe(true);
        }
      }

      for (const [, propDef] of Object.entries<any>(schema.properties)) {
        expect(propDef).toBeDefined();
        expect(typeof propDef).toBe('object');
        expect(
          propDef.type !== undefined || propDef.enum !== undefined || typeof propDef.description === 'string',
        ).toBe(true);

        if (propDef.type !== undefined) {
          const types = Array.isArray(propDef.type) ? propDef.type : [propDef.type];
          expect(types.length).toBeGreaterThan(0);
          for (const t of types) {
            expect(validJsonSchemaTypes.has(t)).toBe(true);
          }
          if (types.includes('array')) {
            expect(propDef.items).toBeDefined();
            expect(typeof propDef.items).toBe('object');
          }
        }

        if (propDef.enum !== undefined) {
          expect(Array.isArray(propDef.enum)).toBe(true);
          expect(propDef.enum.length).toBeGreaterThan(0);
        }
      }
    }

    for (const actionTool of ['fs', 'exec', 'code', 'git', 'fetch', 'workspace', 'computer', 'think', 'memory', 'plan', 'tasks']) {
      const def = byName.get(actionTool)!;
      expect(def.inputSchema.properties.action?.type).toBe('string');
      expect(Array.isArray(def.inputSchema.properties.action?.enum)).toBe(true);
      expect(def.inputSchema.properties.action.enum.length).toBeGreaterThan(0);
    }

    const uiDef = byName.get('ui')!;
    expect(uiDef.inputSchema.properties.method?.type).toBe('string');
    expect(uiDef.inputSchema.properties.method.enum).toEqual(
      expect.arrayContaining(['create_composition', 'set_framework', 'get_framework']),
    );
    expect(uiDef.inputSchema.required).toContain('method');

    const hanzoDef = byName.get('hanzo')!;
    expect(hanzoDef.inputSchema.properties.resource?.type).toBe('string');
    expect(hanzoDef.inputSchema.properties.resource.enum).toEqual(
      expect.arrayContaining(['auth', 'vault', 'connectors', 'describe', 'iam']),
    );
  });

  test('supports chunked stdin JSON-RPC framing and pipelined multi-line writes', async () => {
    const chunkedResp = await rpc.requestChunked(
      'tools/call',
      { name: 'think', arguments: { action: 'think', thought: 'Chunked framing check — αβγ' } },
      5,
    );
    expect(chunkedResp.error).toBeUndefined();
    expect(chunkedResp.result?.isError).toBeFalsy();
    expect(chunkedResp.result?.content?.[0]?.text).toContain('Chunked framing check — αβγ');

    const [batchA, batchB] = await rpc.writeRawBatch([
      { method: 'tools/call', params: { name: 'workspace', arguments: { action: 'version' } } },
      { method: 'tools/call', params: { name: 'computer', arguments: { action: 'info' } } },
    ]);
    expect(batchA.error).toBeUndefined();
    expect(JSON.parse(batchA.result.content[0].text).ok).toBe(true);
    expect(batchB.error).toBeUndefined();
    expect(JSON.parse(batchB.result.content[0].text).ok).toBe(true);
  });

  test('fs: reads, writes, edits via apply_patch, and rejects invalid args', async () => {
    const notesPath = path.join(repoDir, 'notes.txt');
    const readRes = await callToolSuccess('fs', { action: 'read', uri: notesPath });
    const readBody = JSON.parse(readRes.content[0].text);
    expect(readBody.ok).toBe(true);
    expect(readBody.data.text).toContain('hello-e2e-fixture');
    expect(readBody.data.hash).toMatch(/^sha256:[0-9a-f]{64}$/);

    const createdPath = path.join(repoDir, 'created-by-fs.txt');
    const writeRes = await callToolSuccess('fs', {
      action: 'write',
      uri: createdPath,
      content: 'initial line\n',
    });
    const writeBody = JSON.parse(writeRes.content[0].text);
    expect(writeBody.ok).toBe(true);

    await callToolSuccess('fs', {
      action: 'apply_patch',
      uri: createdPath,
      old_text: 'initial line',
      new_text: 'patched line',
      base_hash: writeBody.data.hash,
    });
    expect(await fs.readFile(createdPath, 'utf8')).toBe('patched line\n');

    await expectInvalidRejected('fs', { action: 'unknown_fs_action' });
    await expectInvalidRejected('fs', { action: 'read' });
    await expectInvalidRejected('fs', { action: 'read', uri: 12345 });
    await expectInvalidRejected('fs', { action: 'list', uri: repoDir, depth: 'not-a-number' });
  });

  test('exec: executes command in temp workspace and rejects invalid args', async () => {
    const res = await callToolSuccess('exec', {
      action: 'exec',
      command: 'node -e "process.stdout.write(process.cwd() + \'::exec-ok\')"',
    });
    const body = JSON.parse(res.content[0].text);
    expect(body.ok).toBe(true);
    expect(body.data.exit_code).toBe(0);
    expect(body.data.stdout).toContain(`${realRepoDir}::exec-ok`);

    await expectInvalidRejected('exec', {});
    await expectInvalidRejected('exec', { action: 'unknown_exec_action' });
    await expectInvalidRejected('exec', { action: 'exec' });
    await expectInvalidRejected('exec', { action: 'exec', command: 12345 });
  });

  test('code: extracts symbols and metrics from fixture source and rejects invalid args', async () => {
    const samplePath = path.join(repoDir, 'src', 'sample.ts');
    const outlineRes = await callToolSuccess('code', { action: 'outline', uri: samplePath });
    const outlineBody = JSON.parse(outlineRes.content[0].text);
    expect(outlineBody.ok).toBe(true);
    const symbolNames = outlineBody.data.symbols.map((s: any) => s.name);
    expect(symbolNames).toEqual(expect.arrayContaining(['GreetingConfig', 'greet']));

    const metricsRes = await callToolSuccess('code', { action: 'metrics', uri: repoDir });
    const metricsBody = JSON.parse(metricsRes.content[0].text);
    expect(metricsBody.ok).toBe(true);
    expect(metricsBody.data.total_files).toBeGreaterThanOrEqual(1);

    await expectInvalidRejected('code', {});
    await expectInvalidRejected('code', { action: 'unknown_code_action' });
    await expectInvalidRejected('code', { action: 'outline' });
    await expectInvalidRejected('code', { action: 'outline', uri: 12345 });
    await expectInvalidRejected('code', { action: 'search_symbol' });
  });

  test('git: inspects status and log in temp git repo and rejects invalid args', async () => {
    const statusRes = await callToolSuccess('git', { action: 'status', path: repoDir });
    expect(statusRes.content[0].text).toContain('created-by-fs.txt');

    const logRes = await callToolSuccess('git', { action: 'log', path: repoDir, limit: 5 });
    expect(logRes.content[0].text).toContain('initial fixture');

    await expectInvalidRejected('git', {});
    await expectInvalidRejected('git', { action: 'unknown_git_action' });
    await expectInvalidRejected('git', { action: 'commit', path: repoDir });
    await expectInvalidRejected('git', { action: 'status', path: 12345 });
  });

  test('fetch: GETs/HEADs loopback 127.0.0.1 fixture and rejects invalid args', async () => {
    // External internet fetch, web search, read, and vision require outbound network or HANZO_API_KEY;
    // exercise hermetic loopback HTTP fixture on 127.0.0.1 instead.
    const getRes = await callToolSuccess('fetch', { action: 'get', url: `${baseUrl}/ok` });
    const getBody = JSON.parse(getRes.content[0].text);
    expect(getBody.ok).toBe(true);
    expect(getBody.data.status).toBe(200);
    expect(getBody.data.body).toEqual({ status: 'ok', fixture: 'loopback-e2e' });

    const headRes = await callToolSuccess('fetch', { action: 'head', url: `${baseUrl}/text` });
    const headBody = JSON.parse(headRes.content[0].text);
    expect(headBody.ok).toBe(true);
    expect(headBody.data.status).toBe(200);

    await expectInvalidRejected('fetch', {});
    await expectInvalidRejected('fetch', { action: 'unknown_fetch_action' });
    await expectInvalidRejected('fetch', { action: 'get' });
    await expectInvalidRejected('fetch', { action: 'get', url: 'not-a-valid-url' });
    await expectInvalidRejected('fetch', { action: 'download', url: `${baseUrl}/ok` });
  });

  test('workspace: detects temp repo, writes isolated config, and rejects invalid args', async () => {
    const detectRes = await callToolSuccess('workspace', { action: 'detect', path: repoDir });
    const detectBody = JSON.parse(detectRes.content[0].text);
    expect(detectBody.ok).toBe(true);
    expect(detectBody.data.vcs).toBe('git');
    expect(detectBody.data.languages).toContain('typescript');

    const setRes = await callToolSuccess('workspace', {
      action: 'config',
      sub_action: 'set',
      key: 'e2eProbe',
      value: 'isolated-ok',
    });
    const setBody = JSON.parse(setRes.content[0].text);
    expect(setBody.ok).toBe(true);
    expect(setBody.data.path.startsWith(homeDir)).toBe(true);

    const cfgOnDisk = JSON.parse(await fs.readFile(path.join(homeDir, '.hanzo', 'mcp.json'), 'utf8'));
    expect(cfgOnDisk.e2eProbe).toBe('isolated-ok');

    await expectInvalidRejected('workspace', {});
    await expectInvalidRejected('workspace', { action: 'unknown_workspace_action' });
    await expectInvalidRejected('workspace', { action: 'config', sub_action: 'set', value: 'missing-key' });
    await expectInvalidRejected('workspace', { action: 'detect', path: 12345 });
  });

  test('computer: probes host info in headless sandbox and rejects invalid args', async () => {
    // GUI automation actions (screenshot, click, type, window focus) require a live display
    // and desktop binaries not available in a headless CI/container sandbox, so `info` is the
    // real non-display probe.
    const infoRes = await callToolSuccess('computer', { action: 'info' });
    const infoBody = JSON.parse(infoRes.content[0].text);
    expect(infoBody.ok).toBe(true);
    expect(infoBody.data.platform).toBe(process.platform);
    expect(infoBody.data.arch).toBe(process.arch);
    expect(infoBody.data.display).toBeNull();

    await expectInvalidRejected('computer', {});
    await expectInvalidRejected('computer', { action: 'unknown_computer_action' });
    await expectInvalidRejected('computer', { action: 'type' });
    await expectInvalidRejected('computer', { action: 'click', x: 'bad', y: 10 });
  });

  test('think: runs offline reasoning scratchpad and rejects invalid args', async () => {
    // Cloud LLM actions (consensus, agent, summarize, embed, llm) require HANZO_API_KEY
    // and external API access; exercise offline scratchpad actions (`think`, `critic`).
    const thinkRes = await callToolSuccess('think', {
      action: 'think',
      thought: 'Verify hermetic stdio harness',
      context: 'E2E test context',
    });
    expect(thinkRes.content[0].text).toContain('Verify hermetic stdio harness');

    const criticRes = await callToolSuccess('think', {
      action: 'critic',
      thought: 'Review sample fixture',
      code: 'export const x = 1;',
      language: 'typescript',
    });
    expect(criticRes.content[0].text).toContain('Critical Analysis');

    await expectInvalidRejected('think', {});
    await expectInvalidRejected('think', { action: 'unknown_think_action' });
    await expectInvalidRejected('think', { action: 'consensus' });
    await expectInvalidRejected('think', { action: 'think', thought: 12345 });
  });

  test('memory: stores, recalls, deletes in isolated MEMORY_PATH and rejects invalid args', async () => {
    const storeRes = await callToolSuccess('memory', {
      action: 'store',
      key: 'e2e-item',
      value: 'persisted-memory-value',
      tags: ['e2e'],
    });
    expect(storeRes.content[0].text).toContain('Stored: e2e-item');

    const persisted = JSON.parse(await fs.readFile(memoryPath, 'utf8'));
    expect(persisted.entries.some((e: any) => e.key === 'e2e-item' && e.value === 'persisted-memory-value')).toBe(true);

    const recallRes = await callToolSuccess('memory', { action: 'recall', key: 'e2e-item' });
    expect(recallRes.content[0].text).toContain('persisted-memory-value');

    const delRes = await callToolSuccess('memory', { action: 'delete', key: 'e2e-item' });
    expect(delRes.content[0].text).toContain('Deleted 1');

    await expectInvalidRejected('memory', {});
    await expectInvalidRejected('memory', { action: 'unknown_memory_action' });
    await expectInvalidRejected('memory', { action: 'store', key: 'only-key' });
    await expectInvalidRejected('memory', { action: 'store', key: 'bad-type', value: 12345 });
  });

  test('hanzo: lists resources/actions offline, checks auth status, and rejects invalid args', async () => {
    // Cloud fleet invocations require HANZO_API_KEY and network; probe offline catalog discovery
    // and unauthenticated auth status.
    const listRes = await callToolSuccess('hanzo', {});
    const listBody = JSON.parse(listRes.content[0].text);
    expect(listBody.ok).toBe(true);
    expect(listBody.data.resources).toEqual(expect.arrayContaining(['auth', 'vault', 'connectors', 'iam']));

    const authRes = await callToolSuccess('hanzo', { resource: 'auth', action: 'status' });
    const authBody = JSON.parse(authRes.content[0].text);
    expect(authBody.ok).toBe(true);
    expect(authBody.data.authenticated).toBe(false);

    const iamHelpRes = await callToolSuccess('hanzo', { resource: 'iam' });
    const iamHelpBody = JSON.parse(iamHelpRes.content[0].text);
    expect(iamHelpBody.ok).toBe(true);
    expect(Array.isArray(iamHelpBody.data.actions)).toBe(true);
    expect(iamHelpBody.data.actions.length).toBeGreaterThan(0);

    await expectInvalidRejected('hanzo', { resource: 'nonexistent_subsystem_xyz' });
    await expectInvalidRejected('hanzo', { resource: 'auth', action: 'bogus_auth_action' });
    await expectInvalidRejected('hanzo', { resource: 'iam', args: 'not-an-object' });
    await expectInvalidRejected('hanzo', { resource: 'iam', strayArg: 1 });
  });

  test('plan: creates, shows, updates plan in isolated PLAN_PATH and rejects invalid args', async () => {
    const createRes = await callToolSuccess('plan', {
      action: 'create',
      name: 'E2E Plan',
      goal: 'Exercise plan persistence',
      steps: [
        { description: 'Initialize fixture' },
        { description: 'Verify plan state', dependencies: ['1.1'] },
      ],
    });
    expect(createRes.content[0].text).toContain('Plan #1: E2E Plan');

    const persisted = JSON.parse(await fs.readFile(planPath, 'utf8'));
    expect(persisted.plans).toHaveLength(1);
    expect(persisted.plans[0].name).toBe('E2E Plan');

    const updateRes = await callToolSuccess('plan', {
      action: 'update',
      id: '1',
      stepId: '1.1',
      status: 'completed',
    });
    expect(updateRes.content[0].text).toContain('Updated 1.1: completed');

    const showRes = await callToolSuccess('plan', { action: 'show', id: '1' });
    expect(showRes.content[0].text).toContain('[x] 1.1.');

    await expectInvalidRejected('plan', {});
    await expectInvalidRejected('plan', { action: 'unknown_plan_action' });
    await expectInvalidRejected('plan', { action: 'create', name: 'Incomplete' });
    await expectInvalidRejected('plan', { action: 'create', name: 'Bad', goal: 'G', steps: 'not-an-array' });
  });

  test('tasks: adds, lists, updates tasks in isolated TODO_PATH and rejects invalid args', async () => {
    const addRes = await callToolSuccess('tasks', {
      action: 'add',
      content: 'Verify tasks over stdio',
      priority: 'high',
    });
    expect(addRes.content[0].text).toContain('Added #1: Verify tasks over stdio');

    const persisted = JSON.parse(await fs.readFile(todoPath, 'utf8'));
    expect(persisted.items).toHaveLength(1);
    expect(persisted.items[0].content).toBe('Verify tasks over stdio');

    const updateRes = await callToolSuccess('tasks', {
      action: 'update',
      id: '1',
      status: 'completed',
    });
    expect(updateRes.content[0].text).toContain('Updated #1');

    const listRes = await callToolSuccess('tasks', { action: 'list' });
    expect(listRes.content[0].text).toContain('[completed] Verify tasks over stdio');

    await expectInvalidRejected('tasks', {});
    await expectInvalidRejected('tasks', { action: 'unknown_tasks_action' });
    await expectInvalidRejected('tasks', { action: 'add' });
    await expectInvalidRejected('tasks', { action: 'add', content: 12345 });
    await expectInvalidRejected('tasks', { action: 'update', id: '1', status: 'bogus_status' });
  });

  test('ui: generates composition offline and rejects invalid args', async () => {
    // Registry/GitHub component queries require outbound network or local hanzo/ui checkout;
    // exercise offline `set_framework` and `create_composition`.
    const fwRes = await callToolSuccess('ui', { method: 'set_framework', framework: 'hanzo' });
    expect(fwRes.content[0].text).toContain('Switched to Hanzo UI');

    const compRes = await callToolSuccess('ui', {
      method: 'create_composition',
      name: 'E2EHeroCard',
      components: ['button', 'card'],
      description: 'Generated in stdio harness',
    });
    const compBody = JSON.parse(compRes.content[0].text);
    expect(compBody.name).toBe('E2EHeroCard');
    expect(compBody.code).toContain('import { Button } from "@hanzo/ui/button"');
    expect(compBody.code).toContain('export function E2EHeroCard()');

    await expectInvalidRejected('ui', {});
    await expectInvalidRejected('ui', { method: 'unknown_ui_method' });
    await expectInvalidRejected('ui', { method: 'create_composition' });
    await expectInvalidRejected('ui', { method: 'create_composition', name: 'Bad', components: 'button' });
    await expectInvalidRejected('ui', { method: 'set_framework', framework: 'unknown_fw' });
  });

  test('rejects protocol-level invalid tool arguments and unknown tools cleanly', async () => {
    const nonObjectArgs = await callToolRaw('fs', 'not-an-object');
    expect(nonObjectArgs.error).toBeDefined();
    expect(typeof nonObjectArgs.error!.code).toBe('number');

    const unknownTool = await callToolRaw('definitely_not_a_tool_xyz', {});
    expect(unknownTool.error).toBeUndefined();
    expect(unknownTool.result?.isError).toBe(true);
    expect(unknownTool.result?.content?.[0]?.text).toContain('Unknown tool');
  });

  test('every stdout line emitted by the server is valid JSON-RPC 2.0', () => {
    expect(rpc.stdoutLines.length).toBeGreaterThan(20);
    expect(rpc.invalidStdoutLines).toEqual([]);
  });
});
