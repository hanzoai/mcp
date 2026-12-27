/**
 * HIP-1418 app-to-runtime bindings and read/write op classification.
 */

import { CRM_ACTIONS } from './crm.js';
import { RESEARCH_ACTIONS, SCIENCE_RESEARCH_ACTIONS } from './research.js';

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
      { tool: 'shell', transport: 'local', actions: ['exec', 'ps', 'logs', 'kill', 'wait', 'npx', 'uvx'] },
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
    canonical_tools: [{ tool: 'shell', transport: 'local', actions: ['exec', 'ps', 'logs', 'kill', 'wait', 'npx', 'uvx'] }],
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

export function classifyAccess(opName: string): 'read' | 'write' {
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


