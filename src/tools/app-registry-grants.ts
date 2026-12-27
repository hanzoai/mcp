/**
 * HIP-0300 local app enrollment grants, credential policy & revocation.
 */

import { randomUUID } from 'node:crypto';
import * as fs from 'node:fs/promises';
import * as os from 'node:os';
import * as path from 'node:path';
import type { AppCoverageTier, CatalogAppEntry } from './app-registry.js';

export interface LocalAppGrant {
  grant_id: string;
  app_id: string;
  scopes: string[];
  transport: 'local';
  explicit_consent: true;
  local_endpoint: string | null;
  status: 'active' | 'revoked';
  idempotency_key: string | null;
  created_at: string;
  expires_at: string | null;
  revoked_at: string | null;
  revoke_reason: string | null;
  metadata: Record<string, unknown>;
}

interface GrantStoreFile {
  version: 1;
  grants: LocalAppGrant[];
}

export interface GrantRuntimeSummary {
  coverage: AppCoverageTier;
  implemented_tools: string[];
  honesty_note: string;
}

export interface GrantDeps {
  resolveApp: (idOrNumber: string | number | undefined) => CatalogAppEntry | null;
  getRuntime: (appId: string) => GrantRuntimeSummary;
}

export function normalizeStringArray(input: unknown): string[] | undefined {
  if (input === undefined || input === null) return undefined;
  if (!Array.isArray(input)) return undefined;
  return input
    .map((v) => String(v ?? '').trim())
    .filter((v) => v.length > 0);
}

const FORBIDDEN_CREDENTIAL_KEY_PATTERNS = [
  /api[_-]?key/i,
  /access[_-]?token/i,
  /refresh[_-]?token/i,
  /session[_-]?token/i,
  /bearer/i,
  /password/i,
  /passwd/i,
  /secret/i,
  /private[_-]?key/i,
  /cookie/i,
  /credential/i,
  /extract[_-]?cred/i,
  /scrape[_-]?token/i,
  /bypass[_-]?limit/i,
  /bypass[_-]?rate/i,
  /override[_-]?quota/i,
];



// ── Local Enrollment Grant Store (HIP-0300 explicit grant, idempotency, revocation) ──

function grantsFilePath(): string {
  const custom = process.env.HANZO_APP_GRANTS_PATH?.trim();
  if (custom) return custom;
  return path.join(os.homedir(), '.hanzo', 'app-grants.json');
}

export async function readGrantStore(): Promise<GrantStoreFile> {
  try {
    const raw = await fs.readFile(grantsFilePath(), 'utf8');
    const parsed = JSON.parse(raw);
    if (parsed && Array.isArray(parsed.grants)) {
      return { version: 1, grants: parsed.grants as LocalAppGrant[] };
    }
  } catch {
    // Missing or unreadable file defaults to empty store
  }
  return { version: 1, grants: [] };
}

async function writeGrantStore(store: GrantStoreFile): Promise<void> {
  const target = grantsFilePath();
  await fs.mkdir(path.dirname(target), { recursive: true });
  const tmp = `${target}.${process.pid}.${Date.now()}.tmp`;
  await fs.writeFile(tmp, JSON.stringify(store, null, 2), 'utf8');
  await fs.rename(tmp, target);
}

export function isGrantExpired(grant: LocalAppGrant, now = Date.now()): boolean {
  if (!grant.expires_at) return false;
  const ts = Date.parse(grant.expires_at);
  return Number.isFinite(ts) && ts <= now;
}

function findCredentialPolicyViolation(value: unknown, trail = ''): string | null {
  if (value === null || value === undefined) return null;
  if (typeof value === 'string') {
    for (const pat of FORBIDDEN_CREDENTIAL_KEY_PATTERNS) {
      if (pat.test(value)) {
        return `disallowed credential/bypass token in ${trail || 'value'}`;
      }
    }
    return null;
  }
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      const hit = findCredentialPolicyViolation(value[i], `${trail}[${i}]`);
      if (hit) return hit;
    }
    return null;
  }
  if (typeof value === 'object') {
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      for (const pat of FORBIDDEN_CREDENTIAL_KEY_PATTERNS) {
        if (pat.test(k)) {
          return `disallowed field "${trail ? `${trail}.${k}` : k}" (provider credential extraction and limit bypass are prohibited)`;
        }
      }
      const hit = findCredentialPolicyViolation(v, trail ? `${trail}.${k}` : k);
      if (hit) return hit;
    }
  }
  return null;
}

function validateLocalEndpoint(endpoint: string): boolean {
  const trimmed = endpoint.trim();
  if (trimmed.startsWith('unix://') || trimmed.startsWith('hanzo://')) return true;
  try {
    const u = new URL(trimmed);
    if (u.protocol !== 'http:' && u.protocol !== 'https:' && u.protocol !== 'ws:' && u.protocol !== 'wss:') {
      return false;
    }
    const host = u.hostname.toLowerCase();
    return host === 'localhost' || host === '127.0.0.1' || host === '::1' || host === '[::1]';
  } catch {
    return false;
  }
}

export function summarizeGrantForApp(grants: LocalAppGrant[], appId: string) {
  const matching = grants.filter((g) => g.app_id === appId);
  const active = matching.find((g) => g.status === 'active' && !isGrantExpired(g));
  if (active) {
    return {
      enrolled: true,
      status: 'active' as const,
      grant_id: active.grant_id,
      scopes: active.scopes,
      local_endpoint: active.local_endpoint,
      created_at: active.created_at,
      expires_at: active.expires_at,
    };
  }
  const latestRevoked = [...matching].reverse().find((g) => g.status === 'revoked');
  if (latestRevoked) {
    return {
      enrolled: false,
      status: 'revoked' as const,
      grant_id: latestRevoked.grant_id,
      revoked_at: latestRevoked.revoked_at,
      revoke_reason: latestRevoked.revoke_reason,
    };
  }
  const latestExpired = [...matching].reverse().find((g) => isGrantExpired(g));
  if (latestExpired) {
    return {
      enrolled: false,
      status: 'expired' as const,
      grant_id: latestExpired.grant_id,
      expires_at: latestExpired.expires_at,
    };
  }
  return {
    enrolled: false,
    status: 'none' as const,
    grant_id: null,
  };
}



export async function enrollLocalAppWithDeps(deps: GrantDeps, args: Record<string, any> = {}) {
  const target = args.app_id ?? args.id ?? args.number;
  const app = deps.resolveApp(target);
  if (!app) {
    return {
      error: {
        code: 'NOT_FOUND',
        message: `Unknown app: ${String(target ?? '')}. Enrollment requires a valid HIP-1418 app ID.`,
      },
    };
  }

  if (args.explicit_consent !== true) {
    return {
      error: {
        code: 'CONSENT_REQUIRED',
        message: 'Local app enrollment requires explicit_consent=true. Implicit enrollment is prohibited.',
      },
    };
  }

  const scopes = normalizeStringArray(args.scopes);
  if (!scopes || scopes.length === 0) {
    return {
      error: {
        code: 'INVALID_ARGS',
        message: 'Enrollment requires a non-empty scopes array (e.g. ["app:<id>:read"]).',
      },
    };
  }

  // Enforce credential non-extraction & limit non-bypass policy on all inputs.
  const violation = findCredentialPolicyViolation({
    scopes,
    local_endpoint: args.local_endpoint,
    metadata: args.metadata,
    extra: Object.fromEntries(
      Object.entries(args).filter(
        ([k]) =>
          ![
            'action',
            'app_id',
            'id',
            'number',
            'explicit_consent',
            'scopes',
            'idempotency_key',
            'local_endpoint',
            'expires_at',
            'metadata',
            'path',
            'resource',
            'service',
          ].includes(k),
      ),
    ),
  });
  if (violation) {
    return {
      error: {
        code: 'CREDENTIAL_POLICY_VIOLATION',
        message: `Refused enrollment: ${violation}. Never extract provider credentials or bypass limits.`,
      },
    };
  }

  let localEndpoint: string | null = null;
  if (args.local_endpoint !== undefined && args.local_endpoint !== null && String(args.local_endpoint).trim() !== '') {
    const candidate = String(args.local_endpoint).trim();
    if (!validateLocalEndpoint(candidate)) {
      return {
        error: {
          code: 'INVALID_ARGS',
          message: `local_endpoint must target localhost, 127.0.0.1, ::1, unix://, or hanzo:// (got "${candidate}").`,
        },
      };
    }
    localEndpoint = candidate;
  }

  let expiresAt: string | null = null;
  if (args.expires_at !== undefined && args.expires_at !== null && String(args.expires_at).trim() !== '') {
    const ts = Date.parse(String(args.expires_at));
    if (!Number.isFinite(ts)) {
      return {
        error: {
          code: 'INVALID_ARGS',
          message: `Invalid ISO-8601 expires_at timestamp: ${String(args.expires_at)}`,
        },
      };
    }
    expiresAt = new Date(ts).toISOString();
  }

  const metadata =
    args.metadata && typeof args.metadata === 'object' && !Array.isArray(args.metadata)
      ? (args.metadata as Record<string, unknown>)
      : {};
  const sortedScopes = [...new Set(scopes)].sort();
  const idempotencyKey =
    typeof args.idempotency_key === 'string' && args.idempotency_key.trim()
      ? args.idempotency_key.trim()
      : null;

  const store = await readGrantStore();

  if (idempotencyKey) {
    const existing = store.grants.find((g) => g.idempotency_key === idempotencyKey);
    if (existing) {
      const samePayload =
        existing.app_id === app.id &&
        JSON.stringify([...existing.scopes].sort()) === JSON.stringify(sortedScopes) &&
        existing.local_endpoint === localEndpoint;
      if (!samePayload) {
        return {
          error: {
            code: 'IDEMPOTENCY_CONFLICT',
            message: `Idempotency key "${idempotencyKey}" already used with different enrollment parameters.`,
          },
        };
      }
      const runtime = deps.getRuntime(app.id);
      return {
        data: {
          grant: existing,
          idempotent_replay: true,
          coverage: runtime.coverage,
          implemented_tools: runtime.implemented_tools,
          honesty_note: runtime.honesty_note,
        },
      };
    }
  }

  const grant: LocalAppGrant = {
    grant_id: `grant_${randomUUID()}`,
    app_id: app.id,
    scopes: sortedScopes,
    transport: 'local',
    explicit_consent: true,
    local_endpoint: localEndpoint,
    status: 'active',
    idempotency_key: idempotencyKey,
    created_at: new Date().toISOString(),
    expires_at: expiresAt,
    revoked_at: null,
    revoke_reason: null,
    metadata,
  };

  store.grants.push(grant);
  await writeGrantStore(store);

  const runtime = deps.getRuntime(app.id);
  return {
    data: {
      grant,
      idempotent_replay: false,
      coverage: runtime.coverage,
      implemented_tools: runtime.implemented_tools,
      honesty_note: runtime.honesty_note,
    },
  };
}

export async function revokeLocalAppWithDeps(deps: GrantDeps, args: Record<string, any> = {}) {
  const grantId = typeof args.grant_id === 'string' && args.grant_id.trim() ? args.grant_id.trim() : null;
  const targetApp = args.app_id ?? args.id ?? args.number;
  const app = targetApp !== undefined ? deps.resolveApp(targetApp) : null;

  if (!grantId && !app) {
    return {
      error: {
        code: 'INVALID_ARGS',
        message: 'Provide grant_id or a valid app_id to revoke a local app enrollment.',
      },
    };
  }

  const store = await readGrantStore();
  const matches = store.grants.filter((g) => {
    if (grantId && g.grant_id !== grantId) return false;
    if (app && g.app_id !== app.id) return false;
    return true;
  });

  if (matches.length === 0) {
    return {
      error: {
        code: 'GRANT_NOT_FOUND',
        message: `No matching local enrollment grant found for ${grantId ? `grant_id=${grantId}` : `app_id=${app?.id}`}.`,
      },
    };
  }

  const now = new Date().toISOString();
  const reason = typeof args.reason === 'string' && args.reason.trim() ? args.reason.trim() : null;
  let newlyRevoked = 0;

  for (const grant of matches) {
    if (grant.status !== 'revoked') {
      grant.status = 'revoked';
      grant.revoked_at = now;
      grant.revoke_reason = reason;
      newlyRevoked++;
    }
  }

  if (newlyRevoked > 0) {
    await writeGrantStore(store);
  }

  return {
    data: {
      revoked_count: newlyRevoked,
      already_revoked: newlyRevoked === 0,
      grants: matches,
    },
  };
}


