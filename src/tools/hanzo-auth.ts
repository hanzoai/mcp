/**
 * Unified Hanzo Cloud credential & endpoint resolution for @hanzo/mcp.
 *
 * Mirrors `rust/src/hanzo_api.rs` 1-to-1:
 *   1. Explicit env keys: HANZO_API_KEY, HANZO_USER_KEY, API_KEY, API_TOKEN, HANZO_TOKEN
 *   2. Active CLI login (`~/.local/bin/hanzo auth token`, cached in memory; never `/usr/bin/hanzo`)
 *      Skipped under Jest (`JEST_WORKER_ID`) unless `HANZO_AUTH_CLI=1` so unit tests that
 *      assert missing-key error handling remain deterministic.
 *   3. Base URL: HANZO_API_BASE, HANZO_API_URL, HANZO_CLOUD_API, API_URL -> https://api.hanzo.ai
 *   4. Org header: HANZO_ORG -> X-Org-Id
 */

import { execFileSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

interface CachedCliToken {
  token: string;
  stamp: string;
  checkedAt: number;
}

const DEFAULT_EXPIRY_SKEW_SECONDS = 60;
const MISSING_STATE_NEGATIVE_TTL_MS = 5_000;

let cachedCliToken: CachedCliToken | null = null;

/**
 * Clears the in-memory CLI token cache.
 * For test isolation and explicit invalidation (e.g., on 401/logout).
 */
export function clearHanzoCliTokenCache(): void {
  cachedCliToken = null;
}

export const invalidateHanzoCliTokenCache = clearHanzoCliTokenCache;

/**
 * Canonical shared Hanzo CLI auth paths (matching `hanzo` CLI's `FileVault` & `Config`):
 *   - `credentials`: `<data_local_dir>/hanzo/credentials`
 *   - `configPath`:  `<config_dir>/hanzo/config.toml`
 */
export function sharedAuthPaths(
  platform: NodeJS.Platform = process.platform,
  home: string = os.homedir(),
  env: NodeJS.ProcessEnv = process.env,
): { credentialsPath: string; configPath: string } {
  if (platform === 'darwin') {
    const base = path.join(home, 'Library', 'Application Support', 'hanzo');
    return {
      credentialsPath: path.join(base, 'credentials'),
      configPath: path.join(base, 'config.toml'),
    };
  }
  if (platform === 'win32') {
    const localData = env.LOCALAPPDATA?.trim() || path.join(home, 'AppData', 'Local');
    const roamingConfig = env.APPDATA?.trim() || path.join(home, 'AppData', 'Roaming');
    return {
      credentialsPath: path.join(localData, 'hanzo', 'credentials'),
      configPath: path.join(roamingConfig, 'hanzo', 'config.toml'),
    };
  }
  const dataHome = env.XDG_DATA_HOME?.trim() || path.join(home, '.local', 'share');
  const configHome = env.XDG_CONFIG_HOME?.trim() || path.join(home, '.config');
  return {
    credentialsPath: path.join(dataHome, 'hanzo', 'credentials'),
    configPath: path.join(configHome, 'hanzo', 'config.toml'),
  };
}

function statSignature(filePath: string): string {
  try {
    const st = fs.statSync(filePath);
    return `${st.mtimeMs}:${st.size}`;
  } catch {
    return 'missing';
  }
}

function authStateStamp(): string {
  const { credentialsPath, configPath } = sharedAuthPaths();
  return `${statSignature(credentialsPath)}|${statSignature(configPath)}`;
}

/**
 * Returns `true` when `token` is a JWT whose `exp` claim is within `skewSeconds`
 * of `nowSeconds`. Non-JWT tokens (API keys) or JWTs without `exp` return `false`.
 */
export function isJwtExpiringSoon(
  token: string,
  skewSeconds = DEFAULT_EXPIRY_SKEW_SECONDS,
  nowSeconds = Math.floor(Date.now() / 1000),
): boolean {
  const parts = token.split('.');
  if (parts.length !== 3 || !parts[0] || !parts[1] || !parts[2]) return false;
  try {
    const decoded = Buffer.from(parts[1], 'base64url').toString('utf8');
    const payload = JSON.parse(decoded) as { exp?: unknown };
    if (typeof payload.exp !== 'number' || !Number.isFinite(payload.exp)) return false;
    return payload.exp - skewSeconds <= nowSeconds;
  } catch {
    return false;
  }
}

function resolveCliBinary(): string | null {
  const envBin = process.env.HANZO_BIN?.trim();
  if (envBin && path.resolve(envBin) !== '/usr/bin/hanzo' && path.resolve(envBin) !== '/bin/hanzo') {
    if (fs.existsSync(envBin)) return envBin;
  }
  const home = os.homedir();
  for (const candidate of [
    path.join(home, '.local', 'bin', 'hanzo'),
    path.join(home, '.hanzo', 'bin', 'hanzo'),
  ]) {
    if (fs.existsSync(candidate)) return candidate;
  }

  const pathDirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
  for (const dir of pathDirs) {
    const candidate = path.join(dir, 'hanzo');
    const resolved = path.resolve(candidate);
    if (resolved === '/usr/bin/hanzo' || resolved === '/bin/hanzo') continue;
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

export function resolveHanzoToken(): string {
  const fromEnv = (
    process.env.HANZO_API_KEY ||
    process.env.HANZO_USER_KEY ||
    process.env.API_KEY ||
    process.env.API_TOKEN ||
    process.env.HANZO_TOKEN ||
    ''
  ).trim();
  if (fromEnv) return fromEnv;

  if (process.env.HANZO_AUTH_CLI === '0') return '';
  if (process.env.JEST_WORKER_ID && process.env.HANZO_AUTH_CLI !== '1') return '';

  const stamp = authStateStamp();
  const now = Date.now();
  if (cachedCliToken !== null && cachedCliToken.stamp === stamp) {
    if (cachedCliToken.token !== '') {
      if (!isJwtExpiringSoon(cachedCliToken.token)) {
        return cachedCliToken.token;
      }
    } else if (stamp !== 'missing|missing' || now - cachedCliToken.checkedAt < MISSING_STATE_NEGATIVE_TTL_MS) {
      return '';
    }
  }

  const bin = resolveCliBinary();
  if (!bin) {
    cachedCliToken = { token: '', stamp, checkedAt: now };
    return '';
  }
  try {
    const out = execFileSync(bin, ['auth', 'token'], {
      timeout: 5000,
      stdio: ['ignore', 'pipe', 'ignore'],
      windowsHide: true,
    });
    const fresh = out.toString('utf8').trim();
    cachedCliToken = { token: fresh, stamp: authStateStamp(), checkedAt: Date.now() };
    return fresh;
  } catch {
    cachedCliToken = { token: '', stamp: authStateStamp(), checkedAt: Date.now() };
    return '';
  }
}

export function resolveHanzoApiBase(defaultBase = 'https://api.hanzo.ai'): string {
  const raw =
    process.env.HANZO_API_BASE ||
    process.env.HANZO_API_URL ||
    process.env.HANZO_CLOUD_API ||
    process.env.API_URL ||
    defaultBase;
  return raw.trim().replace(/\/+$/, '').replace(/\/v1$/, '');
}

export function applyHanzoOrgHeader(headers: Record<string, string>): Record<string, string> {
  const org = process.env.HANZO_ORG?.trim();
  if (org) headers['X-Org-Id'] = org;
  return headers;
}
