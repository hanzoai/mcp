import { afterEach, beforeEach, describe, expect, test } from '@jest/globals';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import {
  clearHanzoCliTokenCache,
  invalidateHanzoCliTokenCache,
  isJwtExpiringSoon,
  resolveHanzoApiBase,
  resolveHanzoToken,
  sharedAuthPaths,
} from '../../src/tools/hanzo-auth.js';

function makeJwt(payload: Record<string, unknown>): string {
  const b64 = (obj: unknown) => Buffer.from(JSON.stringify(obj), 'utf8').toString('base64url');
  return `${b64({ alg: 'RS256', typ: 'JWT' })}.${b64(payload)}.sig`;
}

describe('hanzo-auth shared CLI credential resolution', () => {
  let tmpDir: string;
  let savedEnv: Record<string, string | undefined>;

  beforeEach(() => {
    clearHanzoCliTokenCache();
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hanzo-mcp-auth-test-'));
    savedEnv = {
      HANZO_API_KEY: process.env.HANZO_API_KEY,
      HANZO_USER_KEY: process.env.HANZO_USER_KEY,
      API_KEY: process.env.API_KEY,
      API_TOKEN: process.env.API_TOKEN,
      HANZO_TOKEN: process.env.HANZO_TOKEN,
      HANZO_AUTH_CLI: process.env.HANZO_AUTH_CLI,
      HANZO_BIN: process.env.HANZO_BIN,
      XDG_DATA_HOME: process.env.XDG_DATA_HOME,
      XDG_CONFIG_HOME: process.env.XDG_CONFIG_HOME,
    };
    for (const k of ['HANZO_API_KEY', 'HANZO_USER_KEY', 'API_KEY', 'API_TOKEN', 'HANZO_TOKEN']) {
      delete process.env[k];
    }
    process.env.XDG_DATA_HOME = path.join(tmpDir, 'data');
    process.env.XDG_CONFIG_HOME = path.join(tmpDir, 'config');
    process.env.HANZO_AUTH_CLI = '1';
  });

  afterEach(() => {
    clearHanzoCliTokenCache();
    for (const [k, v] of Object.entries(savedEnv)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  test('sharedAuthPaths matches CLI FileVault and Config paths across platforms', () => {
    expect(sharedAuthPaths('linux', '/home/z', {})).toEqual({
      credentialsPath: '/home/z/.local/share/hanzo/credentials',
      configPath: '/home/z/.config/hanzo/config.toml',
    });
    expect(
      sharedAuthPaths('linux', '/home/z', {
        XDG_DATA_HOME: '/xdg/data',
        XDG_CONFIG_HOME: '/xdg/cfg',
      }),
    ).toEqual({
      credentialsPath: '/xdg/data/hanzo/credentials',
      configPath: '/xdg/cfg/hanzo/config.toml',
    });
    expect(sharedAuthPaths('darwin', '/Users/z', {})).toEqual({
      credentialsPath: '/Users/z/Library/Application Support/hanzo/credentials',
      configPath: '/Users/z/Library/Application Support/hanzo/config.toml',
    });
    expect(
      sharedAuthPaths('win32', 'C:\\Users\\z', {
        LOCALAPPDATA: 'C:\\Users\\z\\AppData\\Local',
        APPDATA: 'C:\\Users\\z\\AppData\\Roaming',
      }),
    ).toEqual({
      credentialsPath: path.join('C:\\Users\\z\\AppData\\Local', 'hanzo', 'credentials'),
      configPath: path.join('C:\\Users\\z\\AppData\\Roaming', 'hanzo', 'config.toml'),
    });
  });

  test('isJwtExpiringSoon detects 60s skew and ignores non-JWT keys', () => {
    const now = 1_800_000_000;
    expect(isJwtExpiringSoon(makeJwt({ exp: now + 3600 }), 60, now)).toBe(false);
    expect(isJwtExpiringSoon(makeJwt({ exp: now + 61 }), 60, now)).toBe(false);
    expect(isJwtExpiringSoon(makeJwt({ exp: now + 60 }), 60, now)).toBe(true);
    expect(isJwtExpiringSoon(makeJwt({ exp: now - 10 }), 60, now)).toBe(true);
    expect(isJwtExpiringSoon(makeJwt({ sub: 'u1' }), 60, now)).toBe(false);
    expect(isJwtExpiringSoon('sk-live-0123456789abcdef', 60, now)).toBe(false);
  });

  test('caches live token, refreshes when expiring soon, and clears on logout state change', () => {
    const dataDir = path.join(tmpDir, 'data', 'hanzo');
    const cfgDir = path.join(tmpDir, 'config', 'hanzo');
    fs.mkdirSync(dataDir, { recursive: true });
    fs.mkdirSync(cfgDir, { recursive: true });

    const credsFile = path.join(dataDir, 'credentials');
    const cfgFile = path.join(cfgDir, 'config.toml');
    const counterFile = path.join(tmpDir, 'calls.txt');
    const tokenOutFile = path.join(tmpDir, 'next-token.txt');
    const cliBin = path.join(tmpDir, 'hanzo');

    const nowSec = Math.floor(Date.now() / 1000);
    const liveJwt = makeJwt({ owner: 'hanzo', name: 'z', exp: nowSec + 3600 });
    const expiringJwt = makeJwt({ owner: 'hanzo', name: 'z', exp: nowSec + 10 });
    const rotatedJwt = makeJwt({ owner: 'hanzo', name: 'z', exp: nowSec + 7200 });

    fs.writeFileSync(credsFile, JSON.stringify({ 'hanzo/hanzo/z': '{}' }));
    fs.writeFileSync(cfgFile, '[auth.active]\nhanzo = "hanzo/z"\n');
    fs.writeFileSync(tokenOutFile, liveJwt);
    fs.writeFileSync(
      cliBin,
      `#!/bin/sh
echo "call" >> "${counterFile}"
if [ -s "${tokenOutFile}" ]; then
  cat "${tokenOutFile}"
  exit 0
fi
echo "Error: not signed in" >&2
exit 1
`,
      { mode: 0o755 },
    );
    process.env.HANZO_BIN = cliBin;

    // 1. Initial call invokes CLI once and caches live token.
    expect(resolveHanzoToken()).toBe(liveJwt);
    expect(resolveHanzoToken()).toBe(liveJwt);
    expect(fs.readFileSync(counterFile, 'utf8').trim().split('\n')).toHaveLength(1);

    // 2. Credential file updated (e.g. expiring token written or switch occurred) -> invalidates cache and refreshes.
    fs.writeFileSync(tokenOutFile, expiringJwt);
    fs.writeFileSync(credsFile, JSON.stringify({ 'hanzo/hanzo/z': '{"updated":1}' }));
    expect(resolveHanzoToken()).toBe(expiringJwt);
    expect(fs.readFileSync(counterFile, 'utf8').trim().split('\n')).toHaveLength(2);

    // 3. Cached token is expiring soon (exp = now + 10s <= skew 60s) -> re-invokes CLI for rotated token even without file change.
    fs.writeFileSync(tokenOutFile, rotatedJwt);
    expect(resolveHanzoToken()).toBe(rotatedJwt);
    expect(fs.readFileSync(counterFile, 'utf8').trim().split('\n')).toHaveLength(3);

    // 4. Logout removes credentials and config active pointer -> stamp changes -> returns empty string.
    fs.writeFileSync(tokenOutFile, '');
    fs.writeFileSync(credsFile, '{}');
    fs.writeFileSync(cfgFile, '[auth.active]\n');
    expect(resolveHanzoToken()).toBe('');
    expect(fs.readFileSync(counterFile, 'utf8').trim().split('\n')).toHaveLength(4);

    // 5. Re-login updates credentials -> negative cache invalidates and picks up new token.
    fs.writeFileSync(tokenOutFile, liveJwt);
    fs.writeFileSync(credsFile, JSON.stringify({ 'hanzo/hanzo/z': '{"relogin":true}' }));
    expect(resolveHanzoToken()).toBe(liveJwt);
    expect(fs.readFileSync(counterFile, 'utf8').trim().split('\n')).toHaveLength(5);
  });

  test('explicit env override wins and invalidateHanzoCliTokenCache clears cache', () => {
    process.env.HANZO_API_KEY = 'sk-live-override';
    expect(resolveHanzoToken()).toBe('sk-live-override');
    invalidateHanzoCliTokenCache();
    expect(resolveHanzoApiBase('https://api.hanzo.ai/v1/')).toBe('https://api.hanzo.ai');
  });
});
