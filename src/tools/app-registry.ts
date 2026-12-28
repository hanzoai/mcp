/**
 * HIP-0300 / HIP-1418 — 99-App Unified MCP Discovery, Launch & Coverage Registry
 *
 * Single source of truth for projecting the canonical 99-app Hanzo AI catalog
 * (`src/tools/app-catalog.json`, mirrored verbatim from `hanzoai/hips/app-catalog.json`)
 * against the real, implemented MCP surface (`CANONICAL_TOOL_NAMES`, native `hanzo`
 * resources, `research` science plane, and the generated typed cloud registry in
 * `src/tools/catalog.json`).
 *
 * Honesty contract (Section 13 / HIP-0300):
 *   - NEVER registers fake/placeholder tools for unbuilt apps.
 *   - NEVER advertises operations that do not exist in the typed registry.
 *   - `planned` apps report `implemented_tools: []`, `implemented_operation_count: 0`,
 *     `operation_schema: null`, `routable: false`, and truthful launch/HIP links.
 *   - Scopes, entitlements, local-vs-cloud transport, explicit local enrollment grants,
 *     idempotency keys, revocation, and credential non-extraction policy are enforced.
 */

import { ToolResult } from '../types/index.js';
import appCatalogJson from './app-catalog.json';
import fleetCatalogJson from './catalog.json';
import { resolveHanzoApiBase, resolveHanzoToken } from './hanzo-auth.js';
import { SCIENCE_ACTIONS } from './science.js';
import {
  APP_RUNTIME_BINDINGS,
  classifyAccess,
  type AppRuntimeBinding,
  type CanonicalToolBinding,
  type NativeHanzoResourceBinding,
} from './app-registry-bindings.js';
import {
  enrollLocalAppWithDeps,
  isGrantExpired,
  normalizeStringArray,
  readGrantStore,
  revokeLocalAppWithDeps,
  summarizeGrantForApp,
  type LocalAppGrant,
} from './app-registry-grants.js';

export { APP_RUNTIME_BINDINGS };
export type { AppRuntimeBinding, CanonicalToolBinding, NativeHanzoResourceBinding, LocalAppGrant };

export type AppCoverageTier = 'live' | 'beta' | 'planned';
export type AppTransportKind = 'local' | 'cloud' | 'hybrid' | 'none';
export type RequestedTransport = 'auto' | 'local' | 'cloud';

export interface CatalogAppEntry {
  number: number;
  id: string;
  name: string;
  suite: string;
  hip: string;
  source: string[];
  license: string;
  status: string;
}

export interface AppCatalogDocument {
  schema_version: string;
  brand: string;
  runtime: string;
  initial_count: number;
  availability: string;
  founders: {
    status: string;
    price_usd: number;
    billing: string;
    scope: string;
    excludes: string[];
  };
  apps: CatalogAppEntry[];
}

export interface AppLaunchLinks {
  app_url: string;
  web_url: string;
  deep_link: string;
  hip: string;
  hip_url: string;
  catalog_url: string;
}

export interface ImplementedOperationRef {
  id: string;
  via_tool: string;
  resource?: string;
  action: string;
  transport: 'local' | 'cloud';
  access: 'read' | 'write';
  required_scope: string;
}

export const APP_CATALOG = appCatalogJson as AppCatalogDocument;
const FLEET_CATALOG = fleetCatalogJson as Record<string, { ops: string[] }>;

export const APP_ACTIONS = [
  'apps_list',
  'app_info',
  'app_route',
  'app_status',
  'app_coverage',
  'app_enroll',
  'app_revoke',
] as const;

export type AppRegistryAction = (typeof APP_ACTIONS)[number];

const SHORT_ACTION_ALIAS: Record<string, AppRegistryAction> = {
  list: 'apps_list',
  apps_list: 'apps_list',
  info: 'app_info',
  app_info: 'app_info',
  route: 'app_route',
  app_route: 'app_route',
  status: 'app_status',
  app_status: 'app_status',
  coverage: 'app_coverage',
  app_coverage: 'app_coverage',
  enroll: 'app_enroll',
  app_enroll: 'app_enroll',
  revoke: 'app_revoke',
  app_revoke: 'app_revoke',
};

const CATALOG_URL = 'https://github.com/hanzoai/hips/blob/main/app-catalog.json';


export function buildLaunchLinks(app: CatalogAppEntry): AppLaunchLinks {
  const hipSlug = app.hip.toLowerCase();
  return {
    app_url: `https://hanzo.app/${app.id}`,
    web_url: `https://hanzo.ai/${app.id}`,
    deep_link: `hanzo://${app.id}`,
    hip: app.hip,
    hip_url: `https://hips.hanzo.ai/${hipSlug}`,
    catalog_url: CATALOG_URL,
  };
}

export function resolveApp(idOrNumber: string | number | undefined): CatalogAppEntry | null {
  if (idOrNumber === undefined || idOrNumber === null) return null;
  if (typeof idOrNumber === 'number' && Number.isInteger(idOrNumber)) {
    return APP_CATALOG.apps.find((a) => a.number === idOrNumber) ?? null;
  }
  const raw = String(idOrNumber).trim();
  if (!raw) return null;
  if (/^\d+$/.test(raw)) {
    const n = Number(raw);
    return APP_CATALOG.apps.find((a) => a.number === n) ?? null;
  }
  const lower = raw.toLowerCase();
  return (
    APP_CATALOG.apps.find(
      (a) => a.id.toLowerCase() === lower || a.name.toLowerCase() === lower || a.hip.toLowerCase() === lower,
    ) ?? null
  );
}

function getImplementedOperationsForApp(appId: string): {
  coverage: AppCoverageTier;
  transport: AppTransportKind;
  implemented_tools: string[];
  implemented_fleet_subsystems: string[];
  operations: ImplementedOperationRef[];
  required_entitlement: 'free' | 'cloud';
  honesty_note: string;
} {
  const binding = APP_RUNTIME_BINDINGS[appId];
  if (!binding) {
    return {
      coverage: 'planned',
      transport: 'none',
      implemented_tools: [],
      implemented_fleet_subsystems: [],
      operations: [],
      required_entitlement: 'free',
      honesty_note: 'No MCP tools implemented for this app yet; launch via deep-link URLs only.',
    };
  }

  const operations: ImplementedOperationRef[] = [];
  const toolSet = new Set<string>();
  const subsystemSet = new Set<string>();
  let hasLocal = false;
  let hasCloud = false;

  for (const ct of binding.canonical_tools ?? []) {
    toolSet.add(ct.tool);
    if (ct.transport === 'local') hasLocal = true;
    else hasCloud = true;
    for (const act of ct.actions) {
      const access = classifyAccess(act);
      operations.push({
        id: `${ct.tool}.${act}`,
        via_tool: ct.tool,
        action: act,
        transport: ct.transport,
        access,
        required_scope: `app:${appId}:${access}`,
      });
    }
  }

  for (const hr of binding.hanzo_resources ?? []) {
    toolSet.add('hanzo');
    if (hr.transport === 'local') hasLocal = true;
    else hasCloud = true;
    for (const act of hr.actions) {
      const access = classifyAccess(act);
      operations.push({
        id: `hanzo.${hr.resource}.${act}`,
        via_tool: 'hanzo',
        resource: hr.resource,
        action: act,
        transport: hr.transport,
        access,
        required_scope: `app:${appId}:${access}`,
      });
    }
  }

  for (const sub of binding.fleet_subsystems ?? []) {
    const entry = FLEET_CATALOG[sub];
    if (!entry || !Array.isArray(entry.ops) || entry.ops.length === 0) continue;
    toolSet.add('hanzo');
    subsystemSet.add(sub);
    hasCloud = true;
    const allowedSubset = binding.fleet_op_filter?.[sub];
    const ops = allowedSubset ? entry.ops.filter((op) => allowedSubset.includes(op)) : entry.ops;
    for (const op of ops) {
      const access = classifyAccess(op);
      operations.push({
        id: `hanzo.${sub}.${op}`,
        via_tool: 'hanzo',
        resource: sub,
        action: op,
        transport: 'cloud',
        access,
        required_scope: `app:${appId}:${access}`,
      });
    }
  }

  // If bindings produced zero verified ops (e.g. a subsystem disappeared from catalog.json), downgrade honestly.
  if (operations.length === 0) {
    return {
      coverage: 'planned',
      transport: 'none',
      implemented_tools: [],
      implemented_fleet_subsystems: [],
      operations: [],
      required_entitlement: 'free',
      honesty_note: 'No verified MCP operations available in typed registry.',
    };
  }

  const transport: AppTransportKind = hasLocal && hasCloud ? 'hybrid' : hasLocal ? 'local' : 'cloud';

  return {
    coverage: binding.coverage,
    transport,
    implemented_tools: [...toolSet].sort(),
    implemented_fleet_subsystems: [...subsystemSet].sort(),
    operations,
    required_entitlement: binding.required_entitlement,
    honesty_note: binding.honesty_note,
  };
}

export function scopeMatches(grantedScopes: string[], requiredScope: string): boolean {
  const parts = requiredScope.split(':'); // e.g. app:research:write
  for (const raw of grantedScopes) {
    const g = raw.trim();
    if (!g) continue;
    if (g === '*' || g === requiredScope) return true;
    if (g.endsWith(':*')) {
      const prefix = g.slice(0, -1); // includes trailing ':'
      if (requiredScope.startsWith(prefix)) return true;
    }
    if (parts.length === 3) {
      const [, appId, access] = parts;
      if (g === `app:${appId}` || g === `app:${appId}:*`) return true;
      if (g === `app:*:${access}`) return true;
      if (access === 'read' && (g === `app:${appId}:write` || g === 'read' || g === 'write')) return true;
      if (access === 'write' && g === 'write') return true;
    }
  }
  return false;
}

export function entitlementSatisfied(
  callerEntitlements: string[] | undefined,
  required: 'free' | 'cloud',
): boolean {
  if (!callerEntitlements) return true; // No explicit restriction passed
  const set = new Set(callerEntitlements.map((e) => e.toLowerCase()));
  if (required === 'free') return set.size > 0;
  return (
    set.has('*') ||
    set.has('cloud') ||
    set.has('founders') ||
    set.has('pro') ||
    set.has('business') ||
    set.has('enterprise') ||
    set.has('account')
  );
}

function generateAppOperationSchema(
  app: CatalogAppEntry,
  ops: ImplementedOperationRef[],
): Record<string, unknown> | null {
  if (ops.length === 0) return null;
  const opIds = ops.map((o) => o.id);
  const transports = [...new Set(ops.map((o) => o.transport))].sort();
  return {
    $schema: 'https://json-schema.org/draft/2020-12/schema',
    title: `${app.name} Implemented MCP Operations (${app.hip})`,
    description: `Generated from canonical HIP-1418 catalog and typed MCP registry for ${app.id}. Contains only implemented operations.`,
    type: 'object',
    properties: {
      op: {
        type: 'string',
        enum: opIds,
        description: `Verified implemented operation for ${app.name}`,
      },
      transport: {
        type: 'string',
        enum: transports,
      },
      args: {
        type: 'object',
        description: 'Operation input arguments (use hanzo(resource="describe", args={subsystem, op}) for cloud subsystem schemas).',
      },
    },
    required: ['op'],
  };
}


// ── Public Registry Operations ───────────────────────────────────────────────

export async function listApps(args: Record<string, any> = {}) {
  const suiteFilter = typeof args.suite === 'string' && args.suite.trim() ? args.suite.trim().toLowerCase() : null;
  const coverageFilter =
    typeof args.coverage === 'string' && args.coverage.trim() ? args.coverage.trim().toLowerCase() : null;
  const transportFilter =
    typeof args.transport === 'string' && args.transport.trim() ? args.transport.trim().toLowerCase() : null;
  const queryFilter = typeof args.query === 'string' && args.query.trim() ? args.query.trim().toLowerCase() : null;
  const implementedOnly = Boolean(args.implemented_only);
  const authorizedOnly = Boolean(args.authorized_only);
  const enrolledOnly = Boolean(args.enrolled_only);
  const callerScopes = normalizeStringArray(args.scopes);
  const callerEntitlements = normalizeStringArray(args.entitlements);

  const store = await readGrantStore();

  const items = APP_CATALOG.apps
    .map((app) => {
      const runtime = getImplementedOperationsForApp(app.id);
      const enrollment = summarizeGrantForApp(store.grants, app.id);
      const entitled = entitlementSatisfied(callerEntitlements, runtime.required_entitlement);
      const authorizedOps = !entitled
        ? []
        : callerScopes
          ? runtime.operations.filter((op) => scopeMatches(callerScopes, op.required_scope))
          : runtime.operations;

      return {
        number: app.number,
        id: app.id,
        name: app.name,
        suite: app.suite,
        hip: app.hip,
        catalog_status: app.status,
        coverage: runtime.coverage,
        transport: runtime.transport,
        implemented_tools: entitled ? runtime.implemented_tools : [],
        implemented_fleet_subsystems: entitled ? runtime.implemented_fleet_subsystems : [],
        implemented_operation_count: authorizedOps.length,
        total_operation_count: runtime.operations.length,
        entitled,
        enrollment_status: enrollment.status,
        launch: buildLaunchLinks(app),
      };
    })
    .filter((item) => {
      if (suiteFilter && item.suite.toLowerCase() !== suiteFilter) return false;
      if (coverageFilter && item.coverage !== coverageFilter) return false;
      if (transportFilter && item.transport !== transportFilter) return false;
      if (implementedOnly && item.coverage === 'planned') return false;
      if (authorizedOnly && (!item.entitled || item.implemented_operation_count === 0)) return false;
      if (enrolledOnly && item.enrollment_status !== 'active') return false;
      if (queryFilter) {
        const hay = `${item.id} ${item.name} ${item.suite} ${item.hip}`.toLowerCase();
        if (!hay.includes(queryFilter)) return false;
      }
      return true;
    });

  return {
    schema_version: APP_CATALOG.schema_version,
    catalog_total: APP_CATALOG.apps.length,
    count: items.length,
    filters: {
      suite: suiteFilter,
      coverage: coverageFilter,
      transport: transportFilter,
      query: queryFilter,
      implemented_only: implementedOnly,
      authorized_only: authorizedOnly,
      enrolled_only: enrolledOnly,
      scoped: Boolean(callerScopes),
      entitlement_filtered: Boolean(callerEntitlements),
    },
    apps: items,
  };
}

export async function getAppInfo(args: Record<string, any> = {}) {
  const target = args.app_id ?? args.id ?? args.number;
  const app = resolveApp(target);
  if (!app) {
    return {
      error: {
        code: 'NOT_FOUND',
        message: `Unknown app: ${String(target ?? '')}. Use apps_list to inspect all ${APP_CATALOG.apps.length} canonical HIP-1418 apps.`,
      },
    };
  }

  const callerScopes = normalizeStringArray(args.scopes);
  const callerEntitlements = normalizeStringArray(args.entitlements);
  const runtime = getImplementedOperationsForApp(app.id);
  const store = await readGrantStore();
  const enrollment = summarizeGrantForApp(store.grants, app.id);
  const entitled = entitlementSatisfied(callerEntitlements, runtime.required_entitlement);

  const visibleOps = !entitled
    ? []
    : callerScopes
      ? runtime.operations.filter((op) => scopeMatches(callerScopes, op.required_scope))
      : runtime.operations;

  const scienceApi =
    app.id === 'research' || app.id === 'science'
      ? {
          tool: 'science',
          api_base: `${resolveHanzoApiBase()}/v1/science`,
          actions: [...SCIENCE_ACTIONS],
          endpoints: {
            runs: '/v1/science/runs',
            machines: '/v1/science/machines',
            studies: '/v1/science/studies',
            hypotheses: '/v1/science/hypotheses',
            ledger: '/v1/research/evidence',
            candidates: '/v1/research/candidates',
            experiments: '/v1/research/experiments',
            evaluations: '/v1/research/evaluations',
            claims: '/v1/research/claims',
            decisions: '/v1/research/decisions',
          },
        }
      : undefined;

  return {
    data: {
      number: app.number,
      id: app.id,
      name: app.name,
      suite: app.suite,
      hip: app.hip,
      source: app.source,
      license: app.license,
      catalog_status: app.status,
      coverage: runtime.coverage,
      transport: runtime.transport,
      required_entitlement: runtime.required_entitlement,
      entitled,
      required_scopes: [`app:${app.id}:read`, `app:${app.id}:write`],
      implemented_tools: entitled ? runtime.implemented_tools : [],
      implemented_fleet_subsystems: entitled ? runtime.implemented_fleet_subsystems : [],
      implemented_operation_count: visibleOps.length,
      implemented_operations: visibleOps,
      operation_schema: generateAppOperationSchema(app, visibleOps),
      launch: buildLaunchLinks(app),
      enrollment,
      honesty_note: runtime.honesty_note,
      ...(scienceApi ? { science_api: scienceApi } : {}),
    },
  };
}

export async function routeApp(args: Record<string, any> = {}) {
  const target = args.app_id ?? args.id ?? args.number;
  const app = resolveApp(target);
  if (!app) {
    return {
      error: {
        code: 'NOT_FOUND',
        message: `Unknown app: ${String(target ?? '')}. Valid IDs come from the 99-app HIP-1418 catalog.`,
      },
    };
  }

  const requestedTransport = String(args.transport ?? 'auto').trim().toLowerCase() as RequestedTransport;
  if (requestedTransport !== 'auto' && requestedTransport !== 'local' && requestedTransport !== 'cloud') {
    return {
      error: {
        code: 'INVALID_ARGS',
        message: `Invalid transport "${requestedTransport}". Expected auto, local, or cloud.`,
      },
    };
  }

  const store = await readGrantStore();
  let explicitGrant: LocalAppGrant | undefined;
  if (typeof args.grant_id === 'string' && args.grant_id.trim()) {
    explicitGrant = store.grants.find((g) => g.grant_id === args.grant_id.trim());
    if (!explicitGrant) {
      return {
        error: {
          code: 'GRANT_NOT_FOUND',
          message: `Unknown enrollment grant: ${args.grant_id}`,
        },
      };
    }
    if (explicitGrant.app_id !== app.id) {
      return {
        error: {
          code: 'SCOPE_DENIED',
          message: `Grant ${explicitGrant.grant_id} is scoped to app "${explicitGrant.app_id}", not "${app.id}".`,
        },
      };
    }
    if (explicitGrant.status === 'revoked') {
      return {
        error: {
          code: 'GRANT_REVOKED',
          message: `Grant ${explicitGrant.grant_id} for app "${app.id}" was revoked at ${explicitGrant.revoked_at}.`,
        },
      };
    }
    if (isGrantExpired(explicitGrant)) {
      return {
        error: {
          code: 'GRANT_EXPIRED',
          message: `Grant ${explicitGrant.grant_id} for app "${app.id}" expired at ${explicitGrant.expires_at}.`,
        },
      };
    }
  }

  const runtime = getImplementedOperationsForApp(app.id);
  const launch = buildLaunchLinks(app);
  const requestedOp = typeof args.op === 'string' && args.op.trim() ? args.op.trim() : null;

  // Planned apps NEVER fabricate fake MCP tool calls.
  if (runtime.coverage === 'planned' || runtime.operations.length === 0) {
    if (requestedOp) {
      return {
        error: {
          code: 'NOT_IMPLEMENTED',
          message: `App "${app.id}" (${app.name}) has no implemented MCP tools yet; operation "${requestedOp}" is not implemented.`,
        },
      };
    }
    return {
      data: {
        app_id: app.id,
        name: app.name,
        hip: app.hip,
        coverage: 'planned' as const,
        routable: false,
        transport_selected: 'none' as const,
        implemented_tools: [],
        implemented_fleet_subsystems: [],
        operation_schema: null,
        launch,
        enrollment: summarizeGrantForApp(store.grants, app.id),
        reason: runtime.honesty_note,
      },
    };
  }

  const callerEntitlements = normalizeStringArray(args.entitlements);
  if (!entitlementSatisfied(callerEntitlements, runtime.required_entitlement)) {
    return {
      error: {
        code: 'ENTITLEMENT_DENIED',
        message: `App "${app.id}" requires entitlement "${runtime.required_entitlement}", which is not satisfied by [${(callerEntitlements ?? []).join(', ')}].`,
      },
    };
  }

  // Filter candidate ops by requested transport.
  let candidates = runtime.operations;
  if (requestedTransport === 'local') {
    candidates = runtime.operations.filter((o) => o.transport === 'local');
    if (candidates.length === 0) {
      return {
        error: {
          code: 'TRANSPORT_UNAVAILABLE',
          message: `App "${app.id}" has no implemented local MCP tools (available transport: ${runtime.transport}). Use transport="cloud" or enroll a local bridge via app_enroll.`,
        },
      };
    }
  } else if (requestedTransport === 'cloud') {
    candidates = runtime.operations.filter((o) => o.transport === 'cloud');
    if (candidates.length === 0) {
      return {
        error: {
          code: 'TRANSPORT_UNAVAILABLE',
          message: `App "${app.id}" has no implemented cloud MCP tools (available transport: ${runtime.transport}). Use transport="local".`,
        },
      };
    }
  }

  // Resolve requested operation strictly against implemented ops.
  let selected: ImplementedOperationRef;
  if (requestedOp) {
    const exact = candidates.find(
      (o) =>
        o.id === requestedOp ||
        o.action === requestedOp ||
        (o.resource && `${o.resource}.${o.action}` === requestedOp),
    );
    if (!exact) {
      const existsInOtherTransport = runtime.operations.find(
        (o) => o.id === requestedOp || o.action === requestedOp,
      );
      if (existsInOtherTransport) {
        return {
          error: {
            code: 'TRANSPORT_UNAVAILABLE',
            message: `Operation "${requestedOp}" on app "${app.id}" requires transport="${existsInOtherTransport.transport}", not "${requestedTransport}".`,
          },
        };
      }
      return {
        error: {
          code: 'NOT_IMPLEMENTED',
          message: `Operation "${requestedOp}" is not implemented for app "${app.id}". Never advertising unimplemented operations.`,
        },
      };
    }
    selected = exact;
  } else {
    // Prefer local-first on transport="auto" (HIP-0300 §2.1), read operation first.
    const localRead = candidates.find((o) => o.transport === 'local' && o.access === 'read');
    const localAny = candidates.find((o) => o.transport === 'local');
    const cloudRead = candidates.find((o) => o.transport === 'cloud' && o.access === 'read');
    selected = localRead ?? localAny ?? cloudRead ?? candidates[0];
  }

  // Enforce caller scopes (and explicit local grant scopes if provided).
  const callerScopes = normalizeStringArray(args.scopes) ?? explicitGrant?.scopes;
  if (callerScopes && !scopeMatches(callerScopes, selected.required_scope)) {
    return {
      error: {
        code: 'SCOPE_DENIED',
        message: `Operation "${selected.id}" requires scope "${selected.required_scope}", not granted by [${callerScopes.join(', ')}].`,
      },
    };
  }

  const cloudAuthenticated = Boolean(resolveHanzoToken());
  const cloudEndpoint = `${resolveHanzoApiBase()}/v1/mcp`;
  const inputArgs =
    args.args && typeof args.args === 'object' && !Array.isArray(args.args)
      ? (args.args as Record<string, unknown>)
      : {};

  const dispatch =
    selected.via_tool === 'hanzo' && selected.resource
      ? {
          tool: 'hanzo',
          arguments: {
            resource: selected.resource,
            action: selected.action,
            args: inputArgs,
          },
          ...(FLEET_CATALOG[selected.resource]
            ? {
                describe_call: {
                  tool: 'hanzo',
                  arguments: {
                    resource: 'describe',
                    args: { subsystem: selected.resource, op: selected.action },
                  },
                },
              }
            : {}),
        }
      : {
          tool: selected.via_tool,
          arguments: {
            action: selected.action,
            ...inputArgs,
          },
        };

  const scopedOps = callerScopes
    ? candidates.filter((o) => scopeMatches(callerScopes, o.required_scope))
    : candidates;

  return {
    data: {
      app_id: app.id,
      name: app.name,
      hip: app.hip,
      coverage: runtime.coverage,
      routable: true,
      transport_selected: selected.transport,
      operation: selected,
      dispatch,
      cloud_authenticated: cloudAuthenticated,
      cloud_endpoint: cloudEndpoint,
      operation_schema: generateAppOperationSchema(app, scopedOps),
      launch,
      enrollment: summarizeGrantForApp(store.grants, app.id),
      honesty_note: runtime.honesty_note,
    },
  };
}

export async function getAppStatus(args: Record<string, any> = {}) {
  const store = await readGrantStore();
  const cloudAuthenticated = Boolean(resolveHanzoToken());
  const cloudEndpoint = `${resolveHanzoApiBase()}/v1/mcp`;
  const target = args.app_id ?? args.id ?? args.number;

  if (target !== undefined && target !== null && String(target).trim() !== '') {
    const app = resolveApp(target);
    if (!app) {
      return {
        error: {
          code: 'NOT_FOUND',
          message: `Unknown app: ${String(target)}`,
        },
      };
    }
    const runtime = getImplementedOperationsForApp(app.id);
    const enrollment = summarizeGrantForApp(store.grants, app.id);
    return {
      data: {
        number: app.number,
        id: app.id,
        name: app.name,
        suite: app.suite,
        hip: app.hip,
        catalog_status: app.status,
        coverage: runtime.coverage,
        transport: runtime.transport,
        local_available: runtime.transport === 'local' || runtime.transport === 'hybrid',
        cloud_available: runtime.transport === 'cloud' || runtime.transport === 'hybrid',
        cloud_authenticated: cloudAuthenticated,
        cloud_endpoint: cloudEndpoint,
        implemented_tools: runtime.implemented_tools,
        implemented_fleet_subsystems: runtime.implemented_fleet_subsystems,
        implemented_operation_count: runtime.operations.length,
        enrollment,
        launch: buildLaunchLinks(app),
        honesty_note: runtime.honesty_note,
      },
    };
  }

  // Summary status across all 99 apps
  const activeGrants = store.grants.filter((g) => g.status === 'active' && !isGrantExpired(g));
  const revokedGrants = store.grants.filter((g) => g.status === 'revoked');
  const coverage = await getAppCoverage();
  return {
    data: {
      catalog_total: APP_CATALOG.apps.length,
      catalog_availability: APP_CATALOG.availability,
      cloud_authenticated: cloudAuthenticated,
      cloud_endpoint: cloudEndpoint,
      coverage_counts: coverage.counts,
      active_local_grants: activeGrants.length,
      revoked_local_grants: revokedGrants.length,
      enrolled_app_ids: [...new Set(activeGrants.map((g) => g.app_id))].sort(),
    },
  };
}

export async function getAppCoverage() {
  const counts: Record<AppCoverageTier, number> = { live: 0, beta: 0, planned: 0 };
  const byTier: Record<AppCoverageTier, string[]> = { live: [], beta: [], planned: [] };
  const byTransport: Record<AppTransportKind, number> = { local: 0, cloud: 0, hybrid: 0, none: 0 };
  const bySuite: Record<string, { total: number; live: number; beta: number; planned: number }> = {};
  const fleetSubsystemsUsed = new Set<string>();
  const canonicalToolsUsed = new Set<string>();
  let totalBoundOperations = 0;

  for (const app of APP_CATALOG.apps) {
    const runtime = getImplementedOperationsForApp(app.id);
    counts[runtime.coverage]++;
    byTier[runtime.coverage].push(app.id);
    byTransport[runtime.transport]++;
    totalBoundOperations += runtime.operations.length;

    if (!bySuite[app.suite]) {
      bySuite[app.suite] = { total: 0, live: 0, beta: 0, planned: 0 };
    }
    bySuite[app.suite].total++;
    bySuite[app.suite][runtime.coverage]++;

    for (const sub of runtime.implemented_fleet_subsystems) fleetSubsystemsUsed.add(sub);
    for (const tool of runtime.implemented_tools) canonicalToolsUsed.add(tool);
  }

  return {
    schema_version: APP_CATALOG.schema_version,
    catalog_source: CATALOG_URL,
    total_apps: APP_CATALOG.apps.length,
    counts,
    apps_by_coverage: byTier,
    by_transport: byTransport,
    by_suite: bySuite,
    canonical_tools_used: [...canonicalToolsUsed].sort(),
    implemented_fleet_subsystems: [...fleetSubsystemsUsed].sort(),
    implemented_fleet_subsystem_count: fleetSubsystemsUsed.size,
    total_fleet_subsystems_available: Object.keys(FLEET_CATALOG).length,
    total_bound_operations: totalBoundOperations,
    science_research_api: {
      tool: 'science',
      actions: [...SCIENCE_ACTIONS],
      fleet_subsystem: 'research',
      fleet_operations: FLEET_CATALOG.research?.ops.length ?? 0,
    },
    honesty_guarantee: {
      advertises_unimplemented_tools: false,
      placeholder_tools_registered: 0,
      top_level_canonical_tool_count: 23,
    },
  };
}


export async function enrollLocalApp(args: Record<string, any> = {}) {
  return enrollLocalAppWithDeps({ resolveApp, getRuntime: getImplementedOperationsForApp }, args);
}

export async function revokeLocalApp(args: Record<string, any> = {}) {
  return revokeLocalAppWithDeps({ resolveApp, getRuntime: getImplementedOperationsForApp }, args);
}

function wrapOk(toolName: string, action: string, data: unknown): ToolResult {
  return {
    content: [
      {
        type: 'text',
        text: JSON.stringify({ ok: true, data, error: null, meta: { tool: toolName, action } }, null, 2),
      },
    ],
  };
}

function wrapErr(toolName: string, action: string, code: string, message: string): ToolResult {
  return {
    content: [
      {
        type: 'text',
        text: JSON.stringify({ ok: false, data: null, error: { code, message }, meta: { tool: toolName, action } }, null, 2),
      },
    ],
    isError: true,
  };
}

export function normalizeAppAction(action: string | undefined): AppRegistryAction | null {
  if (!action || typeof action !== 'string') return null;
  return SHORT_ACTION_ALIAS[action.trim().toLowerCase()] ?? null;
}

export async function handleAppRegistryAction(
  rawAction: string,
  args: Record<string, any> = {},
  sourceTool = 'workspace',
): Promise<ToolResult> {
  const action = normalizeAppAction(rawAction);
  if (!action) {
    return wrapErr(
      sourceTool,
      String(rawAction ?? ''),
      'UNKNOWN_ACTION',
      `Unknown app registry action: ${String(rawAction ?? '')}. Available: ${APP_ACTIONS.join(', ')}`,
    );
  }

  try {
    switch (action) {
      case 'apps_list':
        return wrapOk(sourceTool, action, await listApps(args));

      case 'app_info': {
        const res = await getAppInfo(args);
        if (res.error) return wrapErr(sourceTool, action, res.error.code, res.error.message);
        return wrapOk(sourceTool, action, res.data);
      }

      case 'app_route': {
        const res = await routeApp(args);
        if (res.error) return wrapErr(sourceTool, action, res.error.code, res.error.message);
        return wrapOk(sourceTool, action, res.data);
      }

      case 'app_status': {
        const res = await getAppStatus(args);
        if (res.error) return wrapErr(sourceTool, action, res.error.code, res.error.message);
        return wrapOk(sourceTool, action, res.data);
      }

      case 'app_coverage':
        return wrapOk(sourceTool, action, await getAppCoverage());

      case 'app_enroll': {
        const res = await enrollLocalApp(args);
        if (res.error) return wrapErr(sourceTool, action, res.error.code, res.error.message);
        return wrapOk(sourceTool, action, res.data);
      }

      case 'app_revoke': {
        const res = await revokeLocalApp(args);
        if (res.error) return wrapErr(sourceTool, action, res.error.code, res.error.message);
        return wrapOk(sourceTool, action, res.data);
      }
    }
  } catch (err: any) {
    return wrapErr(sourceTool, action, 'ERROR', err?.message || String(err));
  }
}
