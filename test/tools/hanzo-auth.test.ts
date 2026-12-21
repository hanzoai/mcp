import { describe, test, expect, beforeEach, afterEach, jest } from '@jest/globals';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { hanzoFetch, liveHanzoIdentities, requireHanzoToken, resolveHanzoToken, SignedOut, SIGNED_OUT_TEXT } from '../../src/tools/hanzo-auth.js';
import { hanzoTool } from '../../src/tools/unified/hanzo.js';
import { trackerBoardsTool } from '../../src/tools/tracker.js';

const KEYS = ['HANZO_API_KEY_FILE', 'HANZO_API_KEY', 'HANZO_USER_KEY', 'API_KEY', 'API_TOKEN', 'HANZO_TOKEN', 'HANZO_BIN', 'HANZO_AUTH_CLI', 'HOME', 'API_URL'];

const jwt = (claims: Record<string, unknown>): string =>
  [{ alg: 'RS256' }, claims, 'sig'].map((p) => (typeof p === 'string' ? p : Buffer.from(JSON.stringify(p)).toString('base64url'))).join('.');
const now = () => Math.floor(Date.now() / 1000);

describe('hanzo-auth: one credential store, the CLI', () => {
  let dir: string;
  let saved: Record<string, string | undefined>;
  let origFetch: typeof globalThis.fetch;

  /** A `hanzo` that logs each ask to `asked` and prints `token`, and lists three identities. */
  const cli = (token: string) => {
    fs.writeFileSync(path.join(dir, 'token'), token);
    fs.writeFileSync(
      path.join(dir, 'hanzo'),
      `#!/bin/sh
echo "$@" >> "${dir}/asked"
case "$*" in
  "auth token") cat "${dir}/token" ;;
  "auth list --json") echo '[{"key":"admin/a","owner":"admin","subject":"","active":false,"live":false},{"key":"hanzo/a","owner":"hanzo","subject":"a@hanzo.ai","active":false,"live":true},{"key":"hanzo/z","owner":"hanzo","subject":"z@hanzo.ai","active":true,"live":true}]' ;;
  *) echo "not signed in" >&2; exit 1 ;;
esac
`,
      { mode: 0o755 },
    );
    process.env.HANZO_BIN = path.join(dir, 'hanzo');
    process.env.HANZO_AUTH_CLI = '1';
  };
  const asked = (): string[] => (fs.existsSync(path.join(dir, 'asked')) ? fs.readFileSync(path.join(dir, 'asked'), 'utf8').trim().split('\n') : []);

  beforeEach(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hanzo-auth-test-'));
    saved = Object.fromEntries(KEYS.map((k) => [k, process.env[k]]));
    for (const k of KEYS) delete process.env[k];
    process.env.HOME = dir;
    origFetch = globalThis.fetch;
  });

  afterEach(() => {
    globalThis.fetch = origFetch;
    for (const k of KEYS) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
    fs.rmSync(dir, { recursive: true, force: true });
  });

  test('shared auth: the token is the CLI\'s, asked on every call, and the env key beats it', () => {
    cli(jwt({ owner: 'hanzo', exp: now() + 3600 }));
    const t = resolveHanzoToken();
    expect(resolveHanzoToken()).toBe(t);
    expect(asked()).toEqual(['auth token', 'auth token']);

    process.env.HANZO_API_KEY = 'sk-env';
    expect(resolveHanzoToken()).toBe('sk-env');
    expect(asked()).toEqual(['auth token', 'auth token']);
  });

  test('runner file refreshes credentials and never falls back to inherited or login credentials', () => {
    cli('login-token');
    process.env.HANZO_API_KEY = 'stale-env';
    const file = path.join(dir, 'run-credential');
    process.env.HANZO_API_KEY_FILE = file;
    expect(resolveHanzoToken()).toBe('');
    expect(requireHanzoToken()).toEqual({ ok: false, error: 'cannot read run credential file' });
    fs.writeFileSync(file, '');
    expect(resolveHanzoToken()).toBe('');
    expect(requireHanzoToken()).toEqual({ ok: false, error: 'run credential file is empty' });
    fs.writeFileSync(file, '   \n\t  ');
    expect(resolveHanzoToken()).toBe('');
    expect(requireHanzoToken()).toEqual({ ok: false, error: 'run credential file is empty' });
    fs.writeFileSync(file, 'first');
    expect(resolveHanzoToken()).toBe('first');
    expect(requireHanzoToken()).toEqual({ ok: true, token: 'first' });
    fs.writeFileSync(file + '.next', 'second\n');
    fs.renameSync(file + '.next', file);
    expect(resolveHanzoToken()).toBe('second');
    expect(requireHanzoToken()).toEqual({ ok: true, token: 'second' });
    fs.unlinkSync(file);
    expect(resolveHanzoToken()).toBe('');
    expect(requireHanzoToken()).toEqual({ ok: false, error: 'cannot read run credential file' });
    expect(asked()).toEqual([]);
  });

  test('revocation: a sign-out in another process is signed out on the very next call, and no stale token is sent', async () => {
    // The CLI prints a token, then `hanzo auth logout` runs elsewhere and it exits 1.
    cli(jwt({ owner: 'hanzo', exp: now() + 3600 }));
    const bearers: string[] = [];
    globalThis.fetch = jest.fn(async (_url: any, init: any) => {
      bearers.push(init?.headers?.Authorization ?? '');
      return new Response('[]', { status: 200 });
    }) as any;
    process.env.API_URL = 'https://api.example.test';

    const first = await trackerBoardsTool.handler({});
    expect(first.isError).toBeFalsy();
    expect(bearers).toHaveLength(1);
    expect(bearers[0]).toMatch(/^Bearer \S{20,}/);

    fs.writeFileSync(
      path.join(dir, 'hanzo'),
      '#!/bin/sh\necho "$@" >> "' + dir + '/asked"\necho "Error: not signed in — run \\`hanzo auth login\\`" >&2\nexit 1\n',
      { mode: 0o755 },
    );
    const second = await trackerBoardsTool.handler({});
    expect(second.isError).toBe(true);
    expect(second.content[0].text).toContain('signed out — sign in');
    expect(bearers).toHaveLength(1);
    expect(resolveHanzoToken()).toBe('');
  });

  test('refresh: N concurrent calls on an expired login are N asks of `hanzo auth token` and one refresh in the CLI', async () => {
    // A stand-in for the CLI's refresh lock: the first ask refreshes under an exclusive lock file, the rest wait for it.
    fs.writeFileSync(
      path.join(dir, 'hanzo'),
      `#!/bin/sh
echo "$@" >> "${dir}/asked"
if [ ! -e "${dir}/fresh" ]; then
  if (set -C; : > "${dir}/lock") 2>/dev/null; then
    if [ ! -e "${dir}/fresh" ]; then sleep 0.3; echo refreshed >> "${dir}/refreshes"; touch "${dir}/fresh"; fi
    rm -f "${dir}/lock"
  else while [ -e "${dir}/lock" ]; do sleep 0.02; done; fi
fi
echo tok-fresh
`,
      { mode: 0o755 },
    );
    process.env.HANZO_BIN = path.join(dir, 'hanzo');
    process.env.HANZO_AUTH_CLI = '1';

    const tokens = await Promise.all(Array.from({ length: 8 }, async () => resolveHanzoToken()));
    expect(tokens).toEqual(Array(8).fill('tok-fresh'));
    expect(asked()).toEqual(Array(8).fill('auth token'));
    expect(fs.readFileSync(path.join(dir, 'refreshes'), 'utf8').trim().split('\n')).toEqual(['refreshed']);
  });

  test('a CLI that says its session ended is signed out, like one that was never signed in', async () => {
    fs.writeFileSync(
      path.join(dir, 'hanzo'),
      '#!/bin/sh\necho "Error: signed out — sign in (hanzo/a): hanzo auth login --account hanzo/a" >&2\nexit 1\n',
      { mode: 0o755 },
    );
    process.env.HANZO_BIN = path.join(dir, 'hanzo');
    process.env.HANZO_AUTH_CLI = '1';
    process.env.API_URL = 'https://api.example.test';
    expect(resolveHanzoToken()).toBe('');
    const out = await trackerBoardsTool.handler({});
    expect(out.isError).toBe(true);
    expect(out.content[0].text).toContain('signed out — sign in');
  });

  test('a CLI that is signed out gives no token; signing in later is noticed at once', () => {
    cli('');
    expect(resolveHanzoToken()).toBe('');
    fs.writeFileSync(path.join(dir, 'token'), 'tok-later');
    expect(resolveHanzoToken()).toBe('tok-later');
  });

  test('a 401 is SignedOut with the one sentence, never the status or the body', async () => {
    globalThis.fetch = jest.fn(async () => new Response('{"detail":"a validated principal is required"}', { status: 401 })) as any;

    const err = await hanzoFetch('https://api.example.test/v1/x').catch((e) => e);
    expect(err).toBeInstanceOf(SignedOut);
    expect(err.message).toBe(SIGNED_OUT_TEXT);
    expect(err.message.startsWith('signed out — sign in')).toBe(true);
    expect(err.message).toContain('hanzo auth login');
    expect(err.message).not.toMatch(/401|principal/);

    globalThis.fetch = jest.fn(async () => new Response('{}', { status: 200 })) as any;
    expect((await hanzoFetch('https://api.example.test/v1/x')).status).toBe(200);
  });

  test('~/.hanzo/config.json apiKey and credentials.json are no credential', () => {
    fs.mkdirSync(path.join(dir, '.hanzo'));
    fs.writeFileSync(path.join(dir, '.hanzo', 'config.json'), '{"apiKey":"sk-legacy"}');
    fs.writeFileSync(path.join(dir, '.hanzo', 'credentials.json'), '{"token":"tok-legacy"}');
    cli('');
    expect(resolveHanzoToken()).toBe('');
  });

  test('auth list is the CLI rows with live: true, whoami says who and holds no token', async () => {
    cli(jwt({ owner: 'hanzo', name: 'z', email: 'z@hanzo.ai', displayName: 'Z', exp: now() + 3600, orgs: [{ org: 'hanzo', role: 'admin' }] }));
    expect(liveHanzoIdentities()?.map((i) => i.key)).toEqual(['hanzo/a', 'hanzo/z']);

    const list = JSON.parse((await hanzoTool.handler({ resource: 'auth', action: 'list' })).content[0].text!);
    expect(list.ok).toBe(true);
    expect(list.data.identities.map((i: any) => i.key)).toEqual(['hanzo/a', 'hanzo/z']);
    expect(list.data.active).toBe('hanzo/z');

    const me = JSON.parse((await hanzoTool.handler({ resource: 'auth', action: 'whoami' })).content[0].text!);
    expect(me.data).toMatchObject({ authenticated: true, source: 'login', identity: 'hanzo/z', email: 'z@hanzo.ai', name: 'Z', org: 'hanzo' });
    expect(JSON.stringify(me)).not.toContain('sig');

    process.env.HANZO_API_KEY = 'sk-secretvalue';
    const env = JSON.parse((await hanzoTool.handler({ resource: 'auth', action: 'whoami' })).content[0].text!);
    expect(env.data).toEqual({ authenticated: true, source: 'env', key: 'sk-…' });
  });

  test('auth whoami with no credential is not authenticated, and duplicate status alias is refused', async () => {
    cli('');
    const me = JSON.parse((await hanzoTool.handler({ resource: 'auth', action: 'whoami' })).content[0].text!);
    expect(me.data.authenticated).toBe(false);
    expect(me.data.source).toBeNull();

    const bad = await hanzoTool.handler({ resource: 'auth', action: 'status' });
    expect(bad.isError).toBe(true);
    expect(bad.content[0].text).toContain('use `whoami`');
  });
});
