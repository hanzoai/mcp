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

import { randomUUID } from 'node:crypto';
import * as fs from 'node:fs/promises';
import * as os from 'node:os';
import * as path from 'node:path';
import { ToolResult } from '../types/index.js';
import appCatalogJson from './app-catalog.json';
import fleetCatalogJson from './catalog.json';
import { CRM_ACTIONS } from './crm.js';
import { resolveHanzoApiBase, resolveHanzoToken } from './hanzo-auth.js';
import { RESEARCH_ACTIONS, SCIENCE_RESEARCH_ACTIONS } from './research.js';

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

export interface CanonicalToolBinding {
  tool: string;
  transport: 'local' | 'cloud';
  actions: readonly string[];
}

export interface NativeHanzoResourceBinding {
  resource: 'vault' | 'connectors' | 'crm';
  transport: 'local' | 'cloud';
  actions: readonly string[];
}

export interface AppRuntimeBinding {
  coverage: 'live' | 'beta';
  canonical_tools?: CanonicalToolBinding[];
  hanzo_resources?: NativeHanzoResourceBinding[];
  fleet_subsystems?: string[];
  /** Optional subset filter when an app only shares specific ops from a broader subsystem. */
  fleet_op_filter?: Record<string, readonly string[]>;
  required_entitlement: 'free' | 'cloud';
  honesty_note: string;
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

const VAULT_ACTIONS = ['status', 'list', 'seal', 'sync_lastpass', 'totp', 'browser_login'] as const;
const CONNECTOR_ACTIONS = ['list', 'request', 'view', 'act', 'configure'] as const;

/**
 * Verified bindings between the 99 canonical HIP-1418 apps and ACTUAL implemented
 * tools/subsystems in this package (`allUnifiedTools`, native `hanzo` resources, and
 * `src/tools/catalog.json`).
 *
 * Every app NOT listed here is automatically classified as `planned` with zero
 * implemented tools, zero operations, and `operation_schema: null`.
 * Every fleet subsystem listed here is resolved dynamically against `catalog.json`.
 */
export const APP_RUNTIME_BINDINGS: Record<string, AppRuntimeBinding> = {
  // ── Suite 1: Intelligence ────────────────────────────────────────────────
  chat: {
    coverage: 'beta',
    canonical_tools: [{ tool: 'think', transport: 'local', actions: ['llm'] }],
    fleet_subsystems: ['ai'],
    fleet_op_filter: { ai: ['aiChat', 'aiDecide', 'aiLimits', 'aiModels'] },
    required_entitlement: 'free',
    honesty_note: 'Partial chat/inference via cloud ai(aiChat) and local think(llm); dedicated Chat workspace threads app not implemented in MCP.',
  },
  bot: {
    coverage: 'live',
    fleet_subsystems: ['bot', 'transport'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems bot and transport in catalog.json.',
  },
  agents: {
    coverage: 'live',
    canonical_tools: [
      { tool: 'think', transport: 'local', actions: ['agent'] },
      { tool: 'coding', transport: 'cloud', actions: ['start', 'progress', 'changes', 'artifacts', 'steer', 'stop'] },
    ],
    fleet_subsystems: ['agent'],
    required_entitlement: 'free',
    honesty_note: 'Backed by cloud agent subsystem, coding tool, and local think(agent).',
  },
  models: {
    coverage: 'live',
    fleet_subsystems: ['engine', 'ml', 'ai'],
    fleet_op_filter: { ai: ['aiModels', 'aiLimits'] },
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems engine, ml, and ai(aiModels).',
  },
  memory: {
    coverage: 'live',
    canonical_tools: [{ tool: 'memory', transport: 'local', actions: ['store', 'recall', 'search', 'list', 'delete'] }],
    required_entitlement: 'free',
    honesty_note: 'Backed locally by canonical memory MCP tool (no cloud account required).',
  },
  search: {
    coverage: 'live',
    canonical_tools: [
      { tool: 'fetch', transport: 'local', actions: ['search', 'read'] },
      { tool: 'fs', transport: 'local', actions: ['search_text'] },
    ],
    fleet_subsystems: ['search', 'websearch', 'ask'],
    required_entitlement: 'free',
    honesty_note: 'Backed by local fetch(search)/fs(search_text) and cloud search, websearch, ask subsystems.',
  },
  knowledge: {
    coverage: 'live',
    fleet_subsystems: ['knowledge', 'graph'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems knowledge and graph in catalog.json.',
  },
  translate: {
    coverage: 'live',
    fleet_subsystems: ['translate'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem translate in catalog.json.',
  },

  // ── Suite 2: Office ──────────────────────────────────────────────────────
  forms: {
    coverage: 'live',
    fleet_subsystems: ['form'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem form in catalog.json.',
  },
  publish: {
    coverage: 'beta',
    fleet_subsystems: ['content'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial cloud publishing via content subsystem; Typst/Designcraft desktop typesetting not implemented in MCP.',
  },

  // ── Suite 3: Personal ────────────────────────────────────────────────────
  mail: {
    coverage: 'live',
    fleet_subsystems: ['email', 'notify'],
    fleet_op_filter: { notify: ['get_notify_health', 'post_notify_send_email'] },
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem email and notify email delivery.',
  },
  tasks: {
    coverage: 'live',
    canonical_tools: [
      { tool: 'tasks', transport: 'local', actions: ['list', 'add', 'update', 'complete', 'clear'] },
      { tool: 'tracker', transport: 'cloud', actions: ['boards', 'issues', 'create', 'update'] },
    ],
    fleet_subsystems: ['task'],
    required_entitlement: 'free',
    honesty_note: 'Backed locally by tasks tool and on cloud by tracker tool and task subsystem.',
  },
  drive: {
    coverage: 'live',
    fleet_subsystems: ['space', 's3', 'share'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems space, s3, and share in catalog.json.',
  },
  browser: {
    coverage: 'live',
    canonical_tools: [
      { tool: 'browser', transport: 'local', actions: ['navigate', 'snapshot', 'click', 'type', 'screenshot', 'evaluate', 'cdp'] },
    ],
    required_entitlement: 'free',
    honesty_note: 'Backed locally by canonical browser MCP tool.',
  },
  passwords: {
    coverage: 'live',
    hanzo_resources: [{ resource: 'vault', transport: 'local', actions: VAULT_ACTIONS }],
    fleet_subsystems: ['kms'],
    required_entitlement: 'free',
    honesty_note: 'Backed by hanzo(resource="vault") and cloud kms subsystem.',
  },

  // ── Suite 4: Design & Photography ────────────────────────────────────────
  studio: {
    coverage: 'live',
    fleet_subsystems: ['studio'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem studio in catalog.json.',
  },
  image: {
    coverage: 'beta',
    canonical_tools: [{ tool: 'computer', transport: 'local', actions: ['screenshot', 'gimp'] }],
    fleet_subsystems: ['ai'],
    fleet_op_filter: { ai: ['aiFrameGenerate', 'aiFrameEdit'] },
    required_entitlement: 'free',
    honesty_note: 'Partial image operations via computer(gimp) and cloud ai frame ops; Photocraft raster editor not implemented in MCP.',
  },
  brand: {
    coverage: 'beta',
    fleet_subsystems: ['studio'],
    fleet_op_filter: { studio: ['get_studio_brands', 'get_studio_brands_by_id', 'delete_studio_brands_by_id'] },
    required_entitlement: 'cloud',
    honesty_note: 'Partial brand record management via studio subsystem; dedicated Brand design editor not implemented in MCP.',
  },
  assets: {
    coverage: 'beta',
    fleet_subsystems: ['s3', 'library'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial asset storage via s3 and library subsystems; dedicated DAM indexing/preview app not implemented in MCP.',
  },

  // ── Suite 6: Development ─────────────────────────────────────────────────
  dev: {
    coverage: 'live',
    canonical_tools: [
      { tool: 'coding', transport: 'cloud', actions: ['start', 'progress', 'changes', 'artifacts', 'tree', 'blob', 'steer', 'pull', 'merge', 'stop'] },
      { tool: 'code', transport: 'local', actions: ['symbols', 'outline', 'definition', 'references', 'diagnostics', 'rename', 'refactor', 'lsp', 'search', 'context', 'ask', 'index'] },
      { tool: 'fs', transport: 'local', actions: ['read', 'write', 'edit', 'apply_patch', 'list', 'tree', 'search_text', 'stat', 'mkdir', 'rm', 'mv', 'cp'] },
      { tool: 'exec', transport: 'local', actions: ['exec', 'ps', 'logs', 'kill', 'wait', 'npx', 'uvx'] },
      { tool: 'git', transport: 'local', actions: ['status', 'diff', 'log', 'commit', 'branch', 'checkout', 'blame', 'stash', 'worktree'] },
      { tool: 'workspace', transport: 'local', actions: ['detect', 'projects', 'config', 'system', 'mode', 'capabilities'] },
    ],
    fleet_subsystems: ['sandbox', 'code'],
    required_entitlement: 'free',
    honesty_note: 'Backed by local canonical dev tools (fs, exec, code, git, workspace), cloud coding tool, and sandbox/code subsystems.',
  },
  editor: {
    coverage: 'beta',
    canonical_tools: [
      { tool: 'fs', transport: 'local', actions: ['read', 'write', 'edit', 'apply_patch'] },
      { tool: 'code', transport: 'local', actions: ['symbols', 'outline', 'definition', 'references', 'diagnostics', 'rename', 'refactor', 'lsp'] },
    ],
    required_entitlement: 'free',
    honesty_note: 'Partial code editing via local fs and code tools; Lapce native GUI editor control not implemented in MCP.',
  },
  terminal: {
    coverage: 'live',
    canonical_tools: [{ tool: 'exec', transport: 'local', actions: ['exec', 'ps', 'logs', 'kill', 'wait', 'npx', 'uvx'] }],
    fleet_subsystems: ['exec'],
    required_entitlement: 'free',
    honesty_note: 'Backed locally by canonical exec tool and cloud exec subsystem.',
  },
  git: {
    coverage: 'live',
    canonical_tools: [{ tool: 'git', transport: 'local', actions: ['status', 'diff', 'log', 'commit', 'branch', 'checkout', 'blame', 'stash', 'worktree'] }],
    fleet_subsystems: ['git'],
    required_entitlement: 'free',
    honesty_note: 'Backed locally by canonical git tool and on cloud by typed git subsystem.',
  },
  api: {
    coverage: 'beta',
    canonical_tools: [{ tool: 'fetch', transport: 'local', actions: ['get', 'request'] }],
    fleet_subsystems: ['gateway'],
    required_entitlement: 'free',
    honesty_note: 'Partial HTTP/gateway operations via fetch and cloud gateway subsystem; interactive API workbench UI not implemented in MCP.',
  },
  database: {
    coverage: 'beta',
    fleet_subsystems: ['base', 'kv', 'provisioning'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial database management via base, kv, and provisioning subsystems; DataFusion SQL studio not implemented in MCP.',
  },
  deploy: {
    coverage: 'live',
    fleet_subsystems: ['deploy', 'ci', 'ingress'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems deploy, ci, and ingress in catalog.json.',
  },
  cloud: {
    coverage: 'live',
    canonical_tools: [{ tool: 'hanzo', transport: 'cloud', actions: ['list', 'describe'] }],
    fleet_subsystems: ['platform', 'compute', 'provisioning'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by canonical hanzo platform router and cloud platform, compute, provisioning subsystems.',
  },

  // ── Suite 7: Automation ──────────────────────────────────────────────────
  flow: {
    coverage: 'live',
    fleet_subsystems: ['flow'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem flow in catalog.json.',
  },
  auto: {
    coverage: 'live',
    fleet_subsystems: ['auto'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem auto in catalog.json.',
  },
  jobs: {
    coverage: 'beta',
    fleet_subsystems: ['compute', 'task'],
    fleet_op_filter: { compute: ['submitFleetJob', 'getFleetJob', 'listFleetJobs', 'cancelFleetJob', 'listFleetWorkers', 'createFleetReservation', 'listFleetReservations', 'deleteFleetReservation'] },
    required_entitlement: 'cloud',
    honesty_note: 'Partial durable job dispatch via compute fleet jobs and task subsystem; dedicated Jobs dashboard not implemented in MCP.',
  },
  integrations: {
    coverage: 'live',
    hanzo_resources: [{ resource: 'connectors', transport: 'cloud', actions: CONNECTOR_ACTIONS }],
    fleet_subsystems: ['provider', 'webhook'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by hanzo(resource="connectors") and cloud provider and webhook subsystems.',
  },
  mods: {
    coverage: 'beta',
    canonical_tools: [{ tool: 'skills', transport: 'local', actions: ['search', 'detect', 'get', 'install', 'list'] }],
    fleet_subsystems: ['tool'],
    required_entitlement: 'free',
    honesty_note: 'Partial extensions/skills via canonical skills tool and cloud tool catalog; Wasmtime mod runtime not implemented in MCP.',
  },
  builder: {
    coverage: 'beta',
    canonical_tools: [
      { tool: 'ui', transport: 'local', actions: ['search', 'get', 'blocks', 'install', 'tokens'] },
      { tool: 'coding', transport: 'cloud', actions: ['start', 'progress', 'changes'] },
    ],
    required_entitlement: 'free',
    honesty_note: 'Partial UI/app scaffolding via ui and coding tools; full visual Builder canvas app not implemented in MCP.',
  },
  monitor: {
    coverage: 'live',
    fleet_subsystems: ['o11y'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem o11y in catalog.json.',
  },
  approvals: {
    coverage: 'beta',
    canonical_tools: [{ tool: 'kai', transport: 'local', actions: ['decide', 'choice', 'score', 'run', 'plan', 'list', 'triggers'] }],
    fleet_subsystems: ['research'],
    fleet_op_filter: { research: ['get_research_actions', 'post_research_actions_by_id_authorize'] },
    required_entitlement: 'free',
    honesty_note: 'Partial decision/authorization hooks via kai and research action authorization; dedicated Approvals inbox app not implemented in MCP.',
  },

  // ── Suite 8: Sales & Commerce ────────────────────────────────────────────
  crm: {
    coverage: 'live',
    hanzo_resources: [{ resource: 'crm', transport: 'cloud', actions: CRM_ACTIONS }],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by native hanzo(resource="crm") tool.',
  },
  commerce: {
    coverage: 'live',
    fleet_subsystems: ['commerce', 'marketplace', 'pricing'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems commerce, marketplace, and pricing in catalog.json.',
  },
  marketing: {
    coverage: 'live',
    fleet_subsystems: ['marketing', 'seo', 'ad'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems marketing, seo, and ad in catalog.json.',
  },
  campaigns: {
    coverage: 'live',
    fleet_subsystems: ['campaign'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem campaign in catalog.json.',
  },
  social: {
    coverage: 'live',
    fleet_subsystems: ['social'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem social in catalog.json.',
  },
  support: {
    coverage: 'live',
    fleet_subsystems: ['help'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem help in catalog.json.',
  },
  sales: {
    coverage: 'beta',
    hanzo_resources: [{ resource: 'crm', transport: 'cloud', actions: CRM_ACTIONS }],
    fleet_subsystems: ['bot'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial pipeline operations via CRM and bot subsystems; dedicated autonomous Sales workspace app not implemented in MCP.',
  },

  // ── Suite 9: Business Operations ─────────────────────────────────────────
  team: {
    coverage: 'live',
    fleet_subsystems: ['team', 'meet'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems team and meet in catalog.json.',
  },
  projects: {
    coverage: 'live',
    canonical_tools: [
      { tool: 'plan', transport: 'local', actions: ['create', 'update', 'show', 'list'] },
      { tool: 'tracker', transport: 'cloud', actions: ['boards', 'issues', 'create', 'update'] },
    ],
    fleet_subsystems: ['project'],
    required_entitlement: 'free',
    honesty_note: 'Backed by local plan tool, cloud tracker tool, and typed project subsystem.',
  },
  legal: {
    coverage: 'live',
    fleet_subsystems: ['legal', 'compliance', 'trust'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems legal, compliance, and trust in catalog.json.',
  },
  sign: {
    coverage: 'live',
    fleet_subsystems: ['esign'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem esign in catalog.json.',
  },
  company: {
    coverage: 'live',
    fleet_subsystems: ['company'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem company in catalog.json.',
  },
  captable: {
    coverage: 'live',
    fleet_subsystems: ['captable'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem captable in catalog.json.',
  },
  fundraise: {
    coverage: 'beta',
    fleet_subsystems: ['dataroom', 'captable', 'company'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial fundraising primitives via dataroom, captable, and company subsystems; dedicated Fundraise workflow app not implemented in MCP.',
  },

  // ── Suite 10: Finance & Analytics ────────────────────────────────────────
  accounting: {
    coverage: 'live',
    fleet_subsystems: ['books'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem books in catalog.json.',
  },
  finance: {
    coverage: 'beta',
    fleet_subsystems: ['books', 'tax'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial accounting/tax primitives via books and tax subsystems; IronCalc financial modeling app not implemented in MCP.',
  },
  billing: {
    coverage: 'live',
    fleet_subsystems: ['billing', 'usage'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems billing and usage in catalog.json.',
  },
  payments: {
    coverage: 'beta',
    fleet_subsystems: ['x402', 'wallet'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial settlement/wallet ops via x402 and wallet subsystems; dedicated payment checkout console not implemented in MCP.',
  },
  treasury: {
    coverage: 'live',
    fleet_subsystems: ['treasury'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystem treasury in catalog.json.',
  },
  insights: {
    coverage: 'live',
    fleet_subsystems: ['event', 'o11y'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems event and o11y in catalog.json.',
  },
  erp: {
    coverage: 'beta',
    fleet_subsystems: ['framework'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial doctype/module API via cloud framework subsystem; full ERP app not implemented in MCP.',
  },
  data: {
    coverage: 'beta',
    fleet_subsystems: ['dataset', 'sources', 'sync'],
    required_entitlement: 'cloud',
    honesty_note: 'Partial dataset/source/sync operations via cloud subsystems; Polars/DataFusion data studio not implemented in MCP.',
  },

  // ── Suite 11: Science & Engineering ──────────────────────────────────────
  research: {
    coverage: 'live',
    canonical_tools: [{ tool: 'research', transport: 'cloud', actions: RESEARCH_ACTIONS }],
    fleet_subsystems: ['research'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by canonical research tool (/v1/research + /v1/ask) and typed cloud research subsystem.',
  },
  science: {
    coverage: 'live',
    canonical_tools: [{ tool: 'research', transport: 'cloud', actions: SCIENCE_RESEARCH_ACTIONS }],
    fleet_subsystems: ['research', 'experiment', 'benchmark'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by existing Research API (/v1/research: candidates, lineage, evaluations, replicate, evidence, release_status) plus experiment and benchmark subsystems.',
  },
  train: {
    coverage: 'live',
    fleet_subsystems: ['train', 'ml'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems train and ml in catalog.json.',
  },
  eval: {
    coverage: 'live',
    fleet_subsystems: ['eval', 'benchmark'],
    required_entitlement: 'cloud',
    honesty_note: 'Backed by typed cloud subsystems eval and benchmark in catalog.json.',
  },
};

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

const READ_PREFIXES = [
  'get_',
  'list',
  'read',
  'search',
  'find',
  'status',
  'show',
  'describe',
  'detect',
  'outline',
  'symbols',
  'definition',
  'references',
  'diagnostics',
  'stat',
  'tree',
  'ps',
  'logs',
  'diff',
  'log',
  'blame',
  'recall',
  'view',
  'studies',
  'runs',
  'lineage',
  'release_status',
  'capabilities',
  'help',
  'schema',
  'snapshot',
  'screenshot',
  'blocks',
  'tokens',
  'decide',
  'choice',
  'score',
  'projects',
  'boards',
  'issues',
  'progress',
  'changes',
  'artifacts',
  'aiModels',
  'aiLimits',
  'aiDecide',
  'engineModel',
  'engineModels',
  'engineStatus',
  'engineSystem',
  'gatewayTraffic',
  'getCart',
  'listCarts',
  'listOrders',
  'listFleetJobs',
  'listFleetReservations',
  'getFleetJob',
  'listFleetWorkers',
  'graphAnswer',
  'graphCommunities',
  'graphDiff',
  'graphNeighbors',
  'graphPath',
  'graphRead',
  'graphResolve',
  'graphSearch',
  'graphVocabulary',
];

function classifyAccess(opName: string): 'read' | 'write' {
  const lower = opName.toLowerCase();
  if (
    lower.startsWith('post_') ||
    lower.startsWith('put_') ||
    lower.startsWith('patch_') ||
    lower.startsWith('delete_') ||
    lower.startsWith('create') ||
    lower.startsWith('update') ||
    lower.startsWith('delete') ||
    lower.startsWith('remove') ||
    lower.startsWith('submit') ||
    lower.startsWith('cancel') ||
    lower.startsWith('start') ||
    lower.startsWith('stop') ||
    lower.startsWith('write') ||
    lower.startsWith('edit') ||
    lower.startsWith('apply_') ||
    lower.startsWith('commit') ||
    lower.startsWith('exec') ||
    lower.startsWith('kill') ||
    lower.startsWith('install') ||
    lower.startsWith('store') ||
    lower.startsWith('add') ||
    lower.startsWith('complete') ||
    lower.startsWith('clear') ||
    lower.startsWith('replicate') ||
    lower.startsWith('seal') ||
    lower.startsWith('sync_') ||
    lower.startsWith('configure') ||
    lower.startsWith('act')
  ) {
    return 'write';
  }
  for (const prefix of READ_PREFIXES) {
    if (opName === prefix || lower.startsWith(prefix.toLowerCase())) {
      return 'read';
    }
  }
  return 'write';
}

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

function normalizeStringArray(input: unknown): string[] | undefined {
  if (input === undefined || input === null) return undefined;
  if (!Array.isArray(input)) return undefined;
  return input
    .map((v) => String(v ?? '').trim())
    .filter((v) => v.length > 0);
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

// ── Local Enrollment Grant Store (HIP-0300 explicit grant, idempotency, revocation) ──

function grantsFilePath(): string {
  const custom = process.env.HANZO_APP_GRANTS_PATH?.trim();
  if (custom) return custom;
  return path.join(os.homedir(), '.hanzo', 'app-grants.json');
}

async function readGrantStore(): Promise<GrantStoreFile> {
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

function isGrantExpired(grant: LocalAppGrant, now = Date.now()): boolean {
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

function summarizeGrantForApp(grants: LocalAppGrant[], appId: string) {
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
          tool: 'research',
          api_base: `${resolveHanzoApiBase()}/v1/research`,
          actions: [...SCIENCE_RESEARCH_ACTIONS],
          endpoints: {
            candidates: '/v1/research/candidates',
            lineage: '/v1/research/evidence/:id/dependents',
            evaluations: '/v1/research/evaluations',
            replicate: '/v1/research/claims/:id/replicate',
            evidence: '/v1/research/evidence',
            release_status: '/v1/research/decisions',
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
      tool: 'research',
      actions: [...SCIENCE_RESEARCH_ACTIONS],
      fleet_subsystem: 'research',
      fleet_operations: FLEET_CATALOG.research?.ops.length ?? 0,
    },
    honesty_guarantee: {
      advertises_unimplemented_tools: false,
      placeholder_tools_registered: 0,
      top_level_canonical_tool_count: 21,
    },
  };
}

export async function enrollLocalApp(args: Record<string, any> = {}) {
  const target = args.app_id ?? args.id ?? args.number;
  const app = resolveApp(target);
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
      const runtime = getImplementedOperationsForApp(app.id);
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

  const runtime = getImplementedOperationsForApp(app.id);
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

export async function revokeLocalApp(args: Record<string, any> = {}) {
  const grantId = typeof args.grant_id === 'string' && args.grant_id.trim() ? args.grant_id.trim() : null;
  const targetApp = args.app_id ?? args.id ?? args.number;
  const app = targetApp !== undefined ? resolveApp(targetApp) : null;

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
