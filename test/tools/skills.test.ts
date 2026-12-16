import { describe, test, expect, beforeAll, afterAll, beforeEach, afterEach, jest } from '@jest/globals';
import * as fs from 'node:fs/promises';
import * as http from 'node:http';
import { AddressInfo } from 'node:net';
import * as os from 'node:os';
import * as path from 'node:path';
import { SIGNED_OUT_TEXT } from '../../src/tools/hanzo-auth.js';
import { skillsTool, validSlug } from '../../src/tools/skills.js';

describe('skills tool', () => {
  let tmpDir: string;
  let origFetch: typeof globalThis.fetch;
  let savedSkillsDir: string | undefined;
  let savedApiUrl: string | undefined;

  beforeEach(async () => {
    tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), 'hanzo-skills-test-'));
    origFetch = globalThis.fetch;
    savedSkillsDir = process.env.HANZO_SKILLS_DIR;
    savedApiUrl = process.env.HANZOSKILLS_API_URL;
    process.env.HANZO_SKILLS_DIR = tmpDir;
    process.env.HANZOSKILLS_API_URL = 'https://mock.hanzoskills.test';
  });

  afterEach(async () => {
    globalThis.fetch = origFetch;
    if (savedSkillsDir === undefined) delete process.env.HANZO_SKILLS_DIR;
    else process.env.HANZO_SKILLS_DIR = savedSkillsDir;
    if (savedApiUrl === undefined) delete process.env.HANZOSKILLS_API_URL;
    else process.env.HANZOSKILLS_API_URL = savedApiUrl;
    await fs.rm(tmpDir, { recursive: true, force: true });
  });

  test('validates slugs strictly against ^[a-z0-9][a-z0-9_-]{0,63}$', () => {
    for (const ok of ['kai', 'hanzo', 'hanzo-mcp', 'hip-0300', 'skill_1', 'a'.repeat(64)]) {
      expect(validSlug(ok)).toBe(true);
    }
    for (const bad of ['', '-kai', '_kai', 'Kai', '../evil', 'a/b', 'a\\b', 'a.b', 'a b', 'a'.repeat(65)]) {
      expect(validSlug(bad)).toBe(false);
    }
  });

  test('search, get, install, and list roundtrip cleanly while blocking traversal slugs', async () => {
    (globalThis as any).fetch = jest.fn(async (url: any) => {
      const u = String(url);
      if (u === 'https://mock.hanzoskills.test/search.json') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            v: 1,
            t: 2,
            s: [
              { i: 'kai', c: 'hanzo', d: 'Kai calibrated decisions', g: ['hanzo', 'decisions'] },
              { i: 'hanzo-mcp', c: 'hanzo', d: 'Hanzo MCP canonical tools', g: ['mcp'] },
            ],
          }),
        };
      }
      if (u === 'https://mock.hanzoskills.test/skills/kai/SKILL.md') {
        return {
          ok: true,
          status: 200,
          headers: new Headers({ 'content-type': 'text/markdown' }),
          text: async () => '---\nname: kai\ndescription: "Kai calibrated decisions"\n---\n# Kai\nDecide cleanly.\n',
        };
      }
      return { ok: false, status: 404, text: async () => 'not found' };
    });

    const bad = await skillsTool.handler({ action: 'install', slug: '../etc/passwd' });
    expect(bad.isError).toBe(true);
    expect(JSON.parse(bad.content[0].text!).error.code).toBe('INVALID_SLUG');

    const searched = JSON.parse((await skillsTool.handler({ action: 'search', query: 'decisions' })).content[0].text!);
    expect(searched.ok).toBe(true);
    expect(searched.data.skills[0].slug).toBe('kai');

    const got = JSON.parse((await skillsTool.handler({ action: 'get', slug: 'kai' })).content[0].text!);
    expect(got.ok).toBe(true);
    expect(got.data.content).toContain('# Kai');

    const installed = JSON.parse((await skillsTool.handler({ action: 'install', slug: 'kai' })).content[0].text!);
    expect(installed.ok).toBe(true);
    expect(await fs.readFile(path.join(tmpDir, 'kai', 'SKILL.md'), 'utf8')).toContain('# Kai');

    const listed = JSON.parse((await skillsTool.handler({ action: 'list' })).content[0].text!);
    expect(listed.data.installed_count).toBe(1);
    expect(listed.data.installed[0].slug).toBe('kai');
  });
});

describe('skills tool: public with no credential, the org beside it when signed in', () => {
  let server: http.Server;
  let base: string;
  let requests: Array<{ path: string; bearer: string }>;
  const realFetch = globalThis.fetch;
  const saved: Record<string, string | undefined> = {};
  const KEYS = ['HANZOSKILLS_API_URL', 'HANZO_API_URL', 'HANZO_API_BASE', 'HANZO_CLOUD_API', 'API_URL', 'HANZO_API_KEY', 'HANZO_USER_KEY', 'API_KEY', 'API_TOKEN', 'HANZO_TOKEN'];

  beforeAll(async () => {
    server = http.createServer((req, res) => {
      const bearer = String(req.headers.authorization ?? '').replace(/^Bearer /, '');
      requests.push({ path: req.url ?? '', bearer });
      const send = (status: number, body: unknown) => {
        res.writeHead(status, { 'content-type': 'application/json' });
        res.end(JSON.stringify(body));
      };
      if (req.url === '/search.json') return send(200, { s: [{ i: 'kai', c: 'hanzo', d: 'Kai decisions skill' }, { i: 'zeta', d: 'Public last' }] });
      if (req.url === '/v1/tool/skills') {
        if (bearer === 'good') return send(200, { tools: [{ name: 'skill_org_one', description: "The org's own" }] });
        return send(401, { code: 'unauthorized', detail: 'a validated principal is required', status: 401 });
      }
      return send(404, {});
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  });

  afterAll(async () => {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  });

  beforeEach(() => {
    requests = [];
    for (const k of KEYS) {
      saved[k] = process.env[k];
      delete process.env[k];
    }
    process.env.HANZOSKILLS_API_URL = base;
    process.env.HANZO_API_URL = base;
  });

  afterEach(() => {
    globalThis.fetch = realFetch;
    for (const k of KEYS) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
  });

  const run = async (args: Record<string, unknown>) => JSON.parse((await skillsTool.handler(args)).content[0].text!);
  const slugs = (v: any[]) => v.map((s) => s.slug);

  test('signed out: list and search answer from the public catalogue, never asking the org, never an error', async () => {
    const listed = await run({ action: 'list', remote: true });
    expect(listed.ok).toBe(true);
    expect(slugs(listed.data.remote)).toEqual(['kai', 'zeta']);
    expect(listed.data.notice).toBeUndefined();

    const searched = await run({ action: 'search', query: 'decisions' });
    expect(searched.ok).toBe(true);
    expect(searched.data.skills[0].slug).toBe('kai');
    expect(requests.some((r) => r.path === '/v1/tool/skills')).toBe(false);
  });

  test("signed in: the org's skills are listed ahead of the public catalogue", async () => {
    process.env.HANZO_API_KEY = 'good';
    const listed = await run({ action: 'list', remote: true });
    expect(listed.ok).toBe(true);
    expect(slugs(listed.data.remote)).toEqual(['skill_org_one', 'kai', 'zeta']);
    expect(listed.data.remote.map((s: any) => s.source)).toEqual(['hanzo_cloud', 'hanzoskills', 'hanzoskills']);
    expect(listed.data.notice).toBeUndefined();
    expect(requests.find((r) => r.path === '/v1/tool/skills')?.bearer).toBe('good');

    const searched = await run({ action: 'search', query: 'org' });
    expect(searched.data.skills[0].slug).toBe('skill_org_one');
  });

  test('a 401 on the org call (a dead token): the public catalogue still answers, with the signed-out notice and no raw error', async () => {
    process.env.HANZO_API_KEY = 'dead';
    for (const args of [{ action: 'list', remote: true }, { action: 'search', query: 'decisions' }]) {
      const out = await skillsTool.handler(args);
      expect(out.isError).toBeFalsy();
      const body = JSON.parse(out.content[0].text!);
      expect(body.ok).toBe(true);
      expect(body.data.notice).toBe(SIGNED_OUT_TEXT);
      expect(out.content[0].text).toContain('kai');
      expect(out.content[0].text).not.toMatch(/\b401\b|principal|unauthorized/i);
    }
  });

  test('get works signed out and with a dead token', async () => {
    process.env.HANZOSKILLS_API_URL = 'https://mock.skills.test';
    process.env.HANZO_API_URL = 'https://mock.api.test';
    (globalThis as any).fetch = jest.fn(async (url: any) => {
      if (String(url) === 'https://mock.skills.test/skills/kai/SKILL.md') {
        return new Response('---\nname: kai\ndescription: "Kai decisions skill"\n---\n# Kai\n', { status: 200, headers: { 'content-type': 'text/markdown' } });
      }
      return new Response('{"detail":"a validated principal is required"}', { status: 401 });
    });
    for (const key of [undefined, 'dead']) {
      if (key) process.env.HANZO_API_KEY = key;
      const got = await run({ action: 'get', slug: 'kai' });
      expect(got.ok).toBe(true);
      expect(got.data.content).toContain('# Kai');
      const missing = await run({ action: 'get', slug: 'nope' });
      expect(missing.ok).toBe(false);
      expect(missing.error.message).not.toMatch(/\b401\b|principal/);
    }
  });
});
