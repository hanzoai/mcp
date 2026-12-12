import { describe, expect, test, afterAll } from '@jest/globals';
import { spawn } from 'child_process';
import * as fs from 'fs/promises';
import * as http from 'http';
import * as os from 'os';
import * as path from 'path';
import { fsTool } from '../../src/tools/unified/fs.js';
import { execTool } from '../../src/tools/unified/exec.js';
import { hanzoTool } from '../../src/tools/unified/hanzo.js';
import { cloudTools } from '../../src/tools/cloud.js';

const CLI_PATH = path.resolve(process.cwd(), 'dist', 'cli.js');

function rawHttpRequest(
  port: number,
  method: string,
  reqPath: string,
  headers: Record<string, string>,
  body?: string,
): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port, method, path: reqPath, headers }, (res) => {
      let data = '';
      res.on('data', (chunk) => { data += chunk; });
      res.on('end', () => resolve({ status: res.statusCode ?? 0, body: data }));
    });
    req.on('error', reject);
    if (body !== undefined) req.write(body);
    req.end();
  });
}

describe('MCP #84 cross-runtime security hardening', () => {
  const tempDirs: string[] = [];

  afterAll(async () => {
    await Promise.all(tempDirs.map((d) => fs.rm(d, { recursive: true, force: true }).catch(() => {})));
  });

  test('local HTTP server rejects cross-origin CSRF POST and DNS-rebinding Host headers', async () => {
    const workDir = await fs.mkdtemp(path.join(os.tmpdir(), 'hanzo-mcp-sec-http-'));
    tempDirs.push(workDir);

    const child = spawn(process.execPath, [CLI_PATH, 'serve', '-t', 'http', '--port', '0', '--core-only'], {
      cwd: workDir,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, NO_PROXY: '127.0.0.1,localhost,::1' },
    });

    let stderrLog = '';
    const port = await new Promise<number>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`HTTP server timeout: ${stderrLog}`)), 10000);
      child.stderr?.setEncoding('utf8');
      child.stderr?.on('data', (chunk: string) => {
        stderrLog += chunk;
        const m = stderrLog.match(/http:\/\/127\.0\.0\.1:(\d+)/);
        if (m) {
          clearTimeout(timer);
          resolve(Number.parseInt(m[1], 10));
        }
      });
      child.once('exit', (code) => {
        clearTimeout(timer);
        reject(new Error(`HTTP server exited early (${code}): ${stderrLog}`));
      });
    });

    try {
      const payload = JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} });

      // 1. Cross-origin POST must be refused with 403.
      const csrfRes = await rawHttpRequest(
        port,
        'POST',
        '/v1/mcp',
        {
          Host: `127.0.0.1:${port}`,
          Origin: 'https://evil.example',
          'Content-Type': 'application/json',
          Accept: 'application/json',
          'Content-Length': String(Buffer.byteLength(payload)),
        },
        payload,
      );
      expect(csrfRes.status).toBe(403);
      expect(csrfRes.body).toContain('ORIGIN_NOT_ALLOWED');

      // 2. DNS-rebinding Host header on POST and GET /health must be refused with 403.
      const rebindPost = await rawHttpRequest(
        port,
        'POST',
        '/v1/mcp',
        {
          Host: `evil.example:${port}`,
          'Content-Type': 'application/json',
          Accept: 'application/json',
          'Content-Length': String(Buffer.byteLength(payload)),
        },
        payload,
      );
      expect(rebindPost.status).toBe(403);
      expect(rebindPost.body).toContain('HOST_NOT_ALLOWED');

      const rebindHealth = await rawHttpRequest(port, 'GET', '/health', {
        Host: `evil.example:${port}`,
      });
      expect(rebindHealth.status).toBe(403);

      // 3. Legitimate loopback POST still succeeds.
      const okRes = await rawHttpRequest(
        port,
        'POST',
        '/v1/mcp',
        {
          Host: `127.0.0.1:${port}`,
          'Content-Type': 'application/json',
          Accept: 'application/json',
          'Content-Length': String(Buffer.byteLength(payload)),
        },
        payload,
      );
      expect(okRes.status).toBe(200);
      expect(okRes.body).toContain('"tools"');
    } finally {
      child.kill('SIGTERM');
    }
  }, 20000);

  test('TS fs tool refuses writes, dotdot escapes, and ancestor mv targeting broker state', async () => {
    const tmp = await fs.mkdtemp(path.join(os.tmpdir(), 'hanzo-mcp-sec-fs-'));
    tempDirs.push(tmp);
    const fakeHome = path.join(tmp, 'hanzo-home');
    const staged = path.join(tmp, 'staged');
    await fs.mkdir(path.join(staged, 'broker'), { recursive: true });
    await fs.writeFile(path.join(staged, 'broker', 'consent.json'), '{"grants":[]}');

    const prevHome = process.env.HANZO_HOME;
    process.env.HANZO_HOME = fakeHome;
    try {
      const attempts = [
        { action: 'write', uri: path.join(fakeHome, 'broker', 'consent.json'), content: '{}' },
        { action: 'write', uri: path.join(fakeHome, 'nope', '..', 'broker', 'consent.json'), content: '{}' },
        { action: 'write', uri: path.join(fakeHome, 'trust', 'keys.json'), content: '{}' },
        { action: 'mkdir', uri: path.join(fakeHome, 'tools', 'evil'), },
        { action: 'mv', uri: staged, destination: fakeHome },
        ...(process.platform === 'darwin' || process.platform === 'win32'
          ? [{ action: 'write', uri: path.join(fakeHome, 'Trust', 'keys.json'), content: '{}' }]
          : []),
      ];

      for (const args of attempts) {
        const res = await fsTool.handler(args);
        const body = JSON.parse(res.content[0].text!);
        expect(body.ok).toBe(false);
        expect(body.error.code).toBe('PROTECTED');
      }
    } finally {
      if (prevHome === undefined) delete process.env.HANZO_HOME;
      else process.env.HANZO_HOME = prevHome;
    }
  });

  test('TS exec tool unconditionally injects HANZO_AGENT_EXEC=1', async () => {
    const res = await execTool.handler({
      action: 'exec',
      command: 'node -e "process.stdout.write(String(process.env.HANZO_AGENT_EXEC))"',
      env: { HANZO_AGENT_EXEC: '0' },
    });
    const body = JSON.parse(res.content[0].text!);
    expect(body.ok).toBe(true);
    expect(body.data.stdout).toBe('1');
  });

  test('TS hanzo and cloud provider tools withhold raw connection tokens', async () => {
    for (const action of ['get_connection_by_id_token', ' Get-Connection-By-Id-Token ']) {
      const res = await hanzoTool.handler({ resource: 'provider', action, args: { id: 'github:default' } });
      const body = JSON.parse(res.content[0].text!);
      expect(body.ok).toBe(false);
      expect(body.error.code).toBe('WITHHELD');
    }
    const providerTool = cloudTools.find((t) => t.name === 'provider');
    expect(providerTool).toBeDefined();
    const direct = await providerTool!.handler({ op: 'get_connection_by_id_token', input: { id: 'github:default' } });
    expect(direct.isError).toBe(true);
    expect(direct.content[0].text).toContain('WITHHELD');
  });
});
