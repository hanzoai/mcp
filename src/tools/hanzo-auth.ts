/**
 * Unified Hanzo Cloud credential & endpoint resolution for @hanzo/mcp.
 *
 * Mirrors `rust/src/hanzo_api.rs` 1-to-1:
 *   0. Runner-owned HANZO_API_KEY_FILE: read on every call; no fallback if missing.
 *   1. Explicit env keys: HANZO_API_KEY, HANZO_USER_KEY, API_KEY, API_TOKEN, HANZO_TOKEN
 *   2. Active CLI login (`~/.local/bin/hanzo auth token`; never `/usr/bin/hanzo`). The CLI owns the
 *      credential store, its refresh and its refresh lock; no token is held here, so a sign-out in
 *      another process is a sign-out on the very next call, and concurrent calls on an expired login
 *      are one refresh in the CLI.
 *      Skipped under Jest (`JEST_WORKER_ID`) unless `HANZO_AUTH_CLI=1` so unit tests that
 *      assert missing-key error handling remain deterministic.
 *   3. Base URL: HANZO_API_BASE, HANZO_API_URL, HANZO_CLOUD_API, API_URL -> https://api.hanzo.ai
 *   4. Org header: HANZO_ORG -> X-Org-Id
 *
 * A 401 is the person being signed out: `hanzoFetch` throws `SignedOut`, whose message is the one
 * sentence every tool shows. So is a call with no credential: `NO_KEY` begins with the same words.
 */

import { execFileSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

/** What a 401, or a call with no credential, is shown as: `signed out — sign in`, then the one action that signs in. */
export const SIGNED_OUT_TEXT = 'signed out — sign in: run `hanzo auth login`';

/** What a tool says when no credential resolved: signed out, the action that signs in, or the key a machine sets. */
export const NO_KEY = 'signed out — sign in: run `hanzo auth login` or set HANZO_API_KEY (pk-/sk-)';

/** A request answered 401. */
export class SignedOut extends Error {
  constructor() {
    super(SIGNED_OUT_TEXT);
    this.name = 'SignedOut';
  }
}

function resolveCliBinary(): string | null {
  const envBin = process.env.HANZO_BIN?.trim();
  if (envBin && path.resolve(envBin) !== '/usr/bin/hanzo' && path.resolve(envBin) !== '/bin/hanzo') {
    if (fs.existsSync(envBin)) return envBin;
  }
  const localBin = path.join(os.homedir(), '.local', 'bin', 'hanzo');
  if (fs.existsSync(localBin)) return localBin;

  const pathDirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
  for (const dir of pathDirs) {
    const candidate = path.join(dir, 'hanzo');
    const resolved = path.resolve(candidate);
    if (resolved === '/usr/bin/hanzo' || resolved === '/bin/hanzo') continue;
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

/** Whether the CLI may be asked: not disabled, and not Jest without `HANZO_AUTH_CLI=1`. */
function cliAllowed(): boolean {
  if (process.env.HANZO_AUTH_CLI === '0') return false;
  return !(process.env.JEST_WORKER_ID && process.env.HANZO_AUTH_CLI !== '1');
}

/** What `hanzo <args>` printed, or null when there is no CLI or it failed (signed out included). */
function runCli(args: string[]): string | null {
  if (!cliAllowed()) return null;
  const bin = resolveCliBinary();
  if (!bin) return null;
  try {
    return execFileSync(bin, args, { timeout: 3000, stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true })
      .toString('utf8')
      .trim();
  } catch {
    return null;
  }
}

/** The key the environment names, or ''. */
export function envHanzoKey(): string {
  if (process.env.HANZO_API_KEY_FILE !== undefined) {
    try {
      return fs.readFileSync(process.env.HANZO_API_KEY_FILE, 'utf8').trim();
    } catch {
      return '';
    }
  }
  return (
    process.env.HANZO_API_KEY ||
    process.env.HANZO_USER_KEY ||
    process.env.API_KEY ||
    process.env.API_TOKEN ||
    process.env.HANZO_TOKEN ||
    ''
  ).trim();
}

/** An identity as `--as` takes it: `owner` or `owner/name`, never a flag. */
const IDENTITY = /^[A-Za-z0-9_][\w.@+-]*(\/[\w.@+-]+)?$/;

let using: string | null = null;

/** The identity this process acts as, when `use` chose one. */
export function usingHanzoIdentity(): string | null {
  return using;
}

function tokenAs(identity: string): string {
  return IDENTITY.test(identity) ? runCli(['auth', 'token', '--as', identity]) || '' : '';
}

/** Act as `identity` in this process (null: the CLI's active one). False when it holds no login. */
export function useHanzoIdentity(identity: string | null): boolean {
  if (identity !== null && (process.env.HANZO_API_KEY_FILE !== undefined || !tokenAs(identity))) return false;
  using = identity;
  return true;
}

/**
 * The token of the identity named (`who`, else the one `use` chose), else the env key, else what
 * `hanzo auth token` prints now; '' when none. A run credential file admits no other identity.
 */
export function resolveHanzoToken(who?: string): string {
  const named = who ?? using ?? undefined;
  if (process.env.HANZO_API_KEY_FILE !== undefined) return who === undefined ? envHanzoKey() : '';
  if (named !== undefined) return tokenAs(named);
  return envHanzoKey() || runCli(['auth', 'token']) || '';
}

/**
 * Resolve the current bearer token or return the explicit fail-closed auth error.
 * When `HANZO_API_KEY_FILE` is set, rereads the file on every call and surfaces the exact
 * run-credential error (missing/empty) without ever falling back to `HANZO_API_KEY` or CLI login.
 */
export function requireHanzoToken(): { ok: true; token: string } | { ok: false; error: string } {
  if (process.env.HANZO_API_KEY_FILE !== undefined) {
    let raw: string;
    try {
      raw = fs.readFileSync(process.env.HANZO_API_KEY_FILE, 'utf8');
    } catch {
      return { ok: false, error: 'cannot read run credential file' };
    }
    const token = raw.trim();
    if (!token) {
      return { ok: false, error: 'run credential file is empty' };
    }
    return { ok: true, token };
  }
  const token = resolveHanzoToken();
  if (!token) {
    return { ok: false, error: NO_KEY };
  }
  return { ok: true, token };
}

/** fetch for a request that carries the Hanzo bearer: a 401 throws `SignedOut`. */
export async function hanzoFetch(input: string | URL, init?: RequestInit): Promise<Response> {
  const res = await fetch(input, init);
  if (res.status === 401) throw new SignedOut();
  return res;
}

/** One identity the CLI files, as `hanzo auth list --json` prints it. */
export interface HanzoIdentity {
  key: string;
  owner: string;
  subject?: string;
  expiry?: number;
  active: boolean;
  live: boolean;
}

/** The identities the CLI holds a usable credential for, or null when the CLI cannot be asked. */
export function liveHanzoIdentities(): HanzoIdentity[] | null {
  const out = runCli(['auth', 'list', '--json']);
  if (out === null) return null;
  try {
    const rows = JSON.parse(out);
    return Array.isArray(rows) ? rows.filter((r: HanzoIdentity) => r?.live === true) : null;
  } catch {
    return null;
  }
}

/** The claims of a JWT, unverified: for saying who a token is, never for trusting it. */
export function hanzoClaims(token: string): Record<string, any> | null {
  try {
    return JSON.parse(Buffer.from(token.split('.')[1] ?? '', 'base64url').toString('utf8'));
  } catch {
    return null;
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
