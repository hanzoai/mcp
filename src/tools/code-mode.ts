/**
 * Compact 4-Tool Code Mode MCP Profile (`catalog_search`, `catalog_load`, `execute`, `whoami`).
 *
 * Exposes only 4 tiny meta-tools to the model instead of eagerly serializing dozens of
 * full JSON schemas into every prompt (>80% schema token reduction). Agents discover tools
 * by keyword/domain via `catalog_search`, fetch exact schemas on demand via `catalog_load`,
 * inspect active auth/profile state via `whoami`, and invoke registered tools through
 * `execute` with every existing permission, allowlist, path-confinement, and security guard
 * enforced fail-closed.
 */

import * as path from 'path';
import { Tool, ToolResult, READ_ONLY, listed, MCPServerConfig } from '../types/index.js';
import {
  simulateToolExecution,
  type SimulationContext,
  type RiskSimulationResult,
} from '../security/risky-tool-simulator.js';
import {
  envHanzoKey,
  hanzoClaims,
  liveHanzoIdentities,
  NO_KEY,
  resolveHanzoToken,
} from './hanzo-auth.js';

export const CODE_MODE_TOOL_NAMES = [
  'catalog_search',
  'catalog_load',
  'execute',
  'whoami',
] as const;

export type CodeModeToolName = (typeof CODE_MODE_TOOL_NAMES)[number];

export interface CodeModeAuthDecision {
  allowed: boolean;
  reason?: string;
}

export interface CodeModeOptions {
  /** Permission boundaries enforced on every `execute` call (fail-closed). */
  permissions?: MCPServerConfig['permissions'];
  /** Tool names explicitly denied even if present in the source catalog. */
  disabledTools?: string[];
  /** Enable pre-execution risky-tool simulation guard (default: true). */
  enforceSecurityGuard?: boolean;
  /** Block `confirm` verdicts in addition to `block` verdicts (default: false). */
  strictSecurityGuard?: boolean;
  /** Optional simulation context passed to `simulateToolExecution`. */
  simulationContext?: SimulationContext;
  /** Optional custom authorization/RBAC hook evaluated before every `execute` call. */
  authorize?: (
    toolName: string,
    args: Record<string, unknown>,
    simulation?: RiskSimulationResult,
  ) => CodeModeAuthDecision | Promise<CodeModeAuthDecision>;
  /** Optional identity override for testing or server-injected caller context. */
  identityProvider?: () => Record<string, unknown>;
}

const DOMAIN_HINTS: Array<{ domain: string; match: RegExp }> = [
  { domain: 'filesystem', match: /^(fs|read|write|edit|multi_edit|tree|list_files|search|grep|find_files|directory_tree|get_file_info)$/i },
  { domain: 'shell', match: /^(shell|exec|repl|bash|run_command|run_background|process|processes|npx|uvx)$/i },
  { domain: 'code', match: /^(code|code_search|code_context|code_ask|code_index|ast|refactor|jq|symbols|lsp)$/i },
  { domain: 'git', match: /^(git|vcs|diff|commit|branch|worktree)$/i },
  { domain: 'network', match: /^(fetch|web_search|web_read|curl|browser|cdp|desktop_control)$/i },
  { domain: 'cloud', match: /^(hanzo|cloud|vault|kms|connectors|crm|tracker|coding|research|skills|zoo|iam|s3)$/i },
  { domain: 'ai', match: /^(kai|kai_.*|think|llm|plan|memory|tasks|todo|mode|rsi|agent.*)$/i },
  { domain: 'ui', match: /^(ui|ui_.*|figma|component|theme|desktop|computer|gimp)$/i },
  { domain: 'workspace', match: /^(workspace|config|system|repo|version)$/i },
];

const COMMAND_TOOLS = new Set([
  'shell',
  'exec',
  'repl',
  'bash',
  'run_command',
  'run_background',
  'npx',
  'uvx',
  'process',
  'processes',
]);

const NETWORK_TOOLS = new Set([
  'fetch',
  'web_search',
  'web_read',
  'curl',
  'browser',
  'cdp',
  'desktop_control',
]);

const PATH_ARG_KEYS = [
  'path',
  'file_path',
  'filePath',
  'file',
  'target',
  'destination',
  'dest',
  'source',
  'src',
  'dir',
  'directory',
  'cwd',
  'root',
  'paths',
];

function inferDomain(tool: Tool): string {
  for (const hint of DOMAIN_HINTS) {
    if (hint.match.test(tool.name)) {
      return hint.domain;
    }
  }
  const desc = tool.description.toLowerCase();
  if (/\b(file|filesystem|directory|read|write|edit)\b/.test(desc)) return 'filesystem';
  if (/\b(shell|command|terminal|process|exec)\b/.test(desc)) return 'shell';
  if (/\b(git|repository|commit|branch|diff)\b/.test(desc)) return 'git';
  if (/\b(http|url|web|browser|fetch)\b/.test(desc)) return 'network';
  if (/\b(ui|component|design|figma|screen)\b/.test(desc)) return 'ui';
  if (/\b(cloud|hanzo|iam|kms|vault|deploy|billing)\b/.test(desc)) return 'cloud';
  if (/\b(ast|symbol|code|refactor|search)\b/.test(desc)) return 'code';
  return 'general';
}

function summarizeDescription(description: string): string {
  const collapsed = description.replace(/\s+/g, ' ').trim();
  const sentenceEnd = collapsed.search(/[.!?](\s|$)/);
  const first = sentenceEnd > 0 && sentenceEnd <= 140 ? collapsed.slice(0, sentenceEnd + 1) : collapsed;
  return first.length > 140 ? `${first.slice(0, 137)}...` : first;
}

function extractActions(tool: Tool): string[] | undefined {
  const actionProp = tool.inputSchema?.properties?.action;
  if (actionProp && Array.isArray(actionProp.enum)) {
    return actionProp.enum.filter((v: unknown): v is string => typeof v === 'string');
  }
  return undefined;
}

function jsonText(payload: unknown, isError = false): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify(payload, null, 2) }],
    ...(isError ? { isError: true } : {}),
  };
}

function keyPrefix(k: string): string {
  if (k.startsWith('sk-')) return 'sk-…';
  if (k.startsWith('pk-')) return 'pk-…';
  return '…';
}

function resolveDefaultIdentity(): Record<string, unknown> {
  const envKey = envHanzoKey();
  if (envKey) {
    return { authenticated: true, source: 'env', key: keyPrefix(envKey) };
  }
  const token = resolveHanzoToken();
  if (!token) {
    return { authenticated: false, source: null, message: NO_KEY };
  }
  const claims = hanzoClaims(token) ?? {};
  const claim = (k: string): string | null =>
    typeof claims[k] === 'string' && claims[k] ? claims[k] : null;
  const active = liveHanzoIdentities()?.find((i) => i.active)?.key;
  return {
    authenticated: true,
    source: 'login',
    identity:
      active ??
      (claim('owner') && claim('name') ? `${claim('owner')}/${claim('name')}` : null),
    email: claim('email'),
    name: claim('displayName') ?? claim('name'),
    org: claim('owner'),
    orgs: Array.isArray(claims.orgs) ? claims.orgs : [],
  };
}

function isPathInside(candidate: string, allowedRoot: string): boolean {
  const resolvedCandidate = path.resolve(candidate);
  const resolvedRoot = path.resolve(allowedRoot);
  const rel = path.relative(resolvedRoot, resolvedCandidate);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

function collectPathArgs(args: Record<string, unknown>): string[] {
  const found: string[] = [];
  for (const key of PATH_ARG_KEYS) {
    const val = args[key];
    if (typeof val === 'string' && val.trim().length > 0) {
      found.push(val.trim());
    } else if (Array.isArray(val)) {
      for (const item of val) {
        if (typeof item === 'string' && item.trim().length > 0) {
          found.push(item.trim());
        }
      }
    }
  }
  return found;
}

function checkPermissions(
  toolName: string,
  args: Record<string, unknown>,
  permissions?: MCPServerConfig['permissions'],
): CodeModeAuthDecision {
  if (!permissions) {
    return { allowed: true };
  }
  if (permissions.allowCommands === false && COMMAND_TOOLS.has(toolName)) {
    return {
      allowed: false,
      reason: `Permission denied: command execution tool "${toolName}" is disabled by allowCommands=false`,
    };
  }
  if (permissions.allowNetwork === false && NETWORK_TOOLS.has(toolName)) {
    return {
      allowed: false,
      reason: `Permission denied: network tool "${toolName}" is disabled by allowNetwork=false`,
    };
  }

  const paths = collectPathArgs(args);
  if (paths.length > 0) {
    if (permissions.deniedPaths && permissions.deniedPaths.length > 0) {
      for (const candidate of paths) {
        for (const denied of permissions.deniedPaths) {
          if (isPathInside(candidate, denied)) {
            return {
              allowed: false,
              reason: `Permission denied: path "${candidate}" is inside denied path "${denied}"`,
            };
          }
        }
      }
    }
    if (permissions.allowedPaths && permissions.allowedPaths.length > 0) {
      for (const candidate of paths) {
        const permitted = permissions.allowedPaths.some((root) => isPathInside(candidate, root));
        if (!permitted) {
          return {
            allowed: false,
            reason: `Permission denied: path "${candidate}" is outside allowedPaths`,
          };
        }
      }
    }
  }

  return { allowed: true };
}

/**
 * Measure the serialized JSON schema footprint of a tool list (bytes + approx tokens).
 */
export function measureToolSchemaFootprint(tools: Tool[]): {
  toolCount: number;
  bytes: number;
  estimatedTokens: number;
} {
  const serialized = JSON.stringify(tools.map(listed));
  const bytes = Buffer.byteLength(serialized, 'utf-8');
  return {
    toolCount: tools.length,
    bytes,
    estimatedTokens: Math.ceil(bytes / 4),
  };
}

/**
 * Build the compact 4-tool Code Mode surface (`catalog_search`, `catalog_load`,
 * `execute`, `whoami`) wrapping an underlying catalog of registered tools.
 */
export function createCodeModeTools(
  underlyingTools: Tool[],
  options: CodeModeOptions = {},
): Tool[] {
  const disabledSet = new Set(options.disabledTools ?? []);
  const metaNameSet = new Set<string>(CODE_MODE_TOOL_NAMES);

  // Filter out disabled tools and any self-referential meta-tools to prevent recursion.
  const catalog: Tool[] = [];
  const catalogMap = new Map<string, Tool>();
  for (const tool of underlyingTools) {
    if (!tool?.name || disabledSet.has(tool.name) || metaNameSet.has(tool.name)) {
      continue;
    }
    if (!catalogMap.has(tool.name)) {
      catalogMap.set(tool.name, tool);
      catalog.push(tool);
    }
  }

  const indexed = catalog.map((tool) => ({
    tool,
    domain: inferDomain(tool),
    summary: summarizeDescription(tool.description),
    actions: extractActions(tool),
    readOnly: READ_ONLY.has(tool.name),
    searchable: `${tool.name} ${inferDomain(tool)} ${tool.description} ${(extractActions(tool) ?? []).join(' ')}`.toLowerCase(),
  }));

  const enforceGuard = options.enforceSecurityGuard !== false;

  const catalogSearchTool: Tool = {
    name: 'catalog_search',
    description: 'Search available tools by keyword or domain without loading full schemas.',
    inputSchema: {
      type: 'object',
      properties: {
        query: { type: 'string', description: 'Keyword(s) to match tool name, domain, or description.' },
        domain: { type: 'string', description: 'Optional domain filter (filesystem, shell, code, git, network, cloud, ai, ui, workspace).' },
        limit: { type: 'number', description: 'Max matches to return (default 15, max 50).' },
      },
      required: [],
    },
    handler: async (args: Record<string, unknown> = {}): Promise<ToolResult> => {
      const query = typeof args.query === 'string' ? args.query.trim().toLowerCase() : '';
      const domain = typeof args.domain === 'string' ? args.domain.trim().toLowerCase() : '';
      const rawLimit = typeof args.limit === 'number' && Number.isFinite(args.limit) ? Math.floor(args.limit) : 15;
      const limit = Math.max(1, Math.min(50, rawLimit));

      const tokens = query ? query.split(/\s+/).filter(Boolean) : [];

      const scored = indexed
        .filter((entry) => !domain || entry.domain === domain)
        .map((entry) => {
          if (tokens.length === 0) {
            return { entry, score: 1 };
          }
          let score = 0;
          const nameLower = entry.tool.name.toLowerCase();
          for (const tok of tokens) {
            if (nameLower === tok) score += 10;
            else if (nameLower.includes(tok)) score += 6;
            else if (entry.domain === tok) score += 4;
            else if (entry.actions?.some((a) => a.toLowerCase().includes(tok))) score += 3;
            else if (entry.searchable.includes(tok)) score += 1;
          }
          return { entry, score };
        })
        .filter((r) => r.score > 0)
        .sort((a, b) => b.score - a.score || a.entry.tool.name.localeCompare(b.entry.tool.name));

      const matches = scored.slice(0, limit).map(({ entry }) => ({
        name: entry.tool.name,
        domain: entry.domain,
        summary: entry.summary,
        readOnly: entry.readOnly,
        ...(entry.actions ? { actions: entry.actions } : {}),
      }));

      return jsonText({
        ok: true,
        totalCatalog: catalog.length,
        matched: scored.length,
        tools: matches,
      });
    },
  };

  const catalogLoadTool: Tool = {
    name: 'catalog_load',
    description: 'Load exact input schema(s) on demand for tool name(s) found via catalog_search.',
    inputSchema: {
      type: 'object',
      properties: {
        name: { type: 'string', description: 'Single tool name to load.' },
        names: {
          type: 'array',
          items: { type: 'string' },
          description: 'Multiple tool names to load in one call (max 10).',
        },
      },
      required: [],
    },
    handler: async (args: Record<string, unknown> = {}): Promise<ToolResult> => {
      const requested: string[] = [];
      if (typeof args.name === 'string' && args.name.trim()) {
        requested.push(args.name.trim());
      }
      if (Array.isArray(args.names)) {
        for (const item of args.names) {
          if (typeof item === 'string' && item.trim()) {
            requested.push(item.trim());
          }
        }
      }
      const unique = [...new Set(requested)].slice(0, 10);
      if (unique.length === 0) {
        return jsonText({ ok: false, error: 'Provide "name" or "names" to load tool schema(s).' }, true);
      }

      const loaded: Array<ReturnType<typeof listed>> = [];
      const missing: string[] = [];
      for (const n of unique) {
        const found = catalogMap.get(n);
        if (found) {
          loaded.push(listed(found));
        } else {
          missing.push(n);
        }
      }

      if (loaded.length === 0) {
        return jsonText({ ok: false, error: `Unknown or disabled tool(s): ${missing.join(', ')}`, missing }, true);
      }
      return jsonText({
        ok: true,
        tools: loaded,
        ...(missing.length > 0 ? { missing } : {}),
      });
    },
  };

  const executeTool: Tool = {
    name: 'execute',
    description: 'Invoke a registered catalog tool with full permission, allowlist, and security guard enforcement.',
    inputSchema: {
      type: 'object',
      properties: {
        tool: { type: 'string', description: 'Registered tool name to execute.' },
        arguments: { type: 'object', description: 'Arguments matching the schema returned by catalog_load.' },
      },
      required: ['tool'],
    },
    handler: async (rawArgs: Record<string, unknown> = {}): Promise<ToolResult> => {
      const rawName =
        typeof rawArgs.tool === 'string'
          ? rawArgs.tool
          : typeof rawArgs.name === 'string'
            ? rawArgs.name
            : '';
      const toolName = rawName.trim();
      if (!toolName) {
        return jsonText({ ok: false, error: 'Missing required "tool" name.' }, true);
      }
      if (metaNameSet.has(toolName)) {
        return jsonText(
          { ok: false, error: `Refused: meta-tool "${toolName}" cannot be invoked recursively through execute.` },
          true,
        );
      }
      if (disabledSet.has(toolName)) {
        return jsonText(
          { ok: false, error: `Permission denied: tool "${toolName}" is disabled.` },
          true,
        );
      }
      const target = catalogMap.get(toolName);
      if (!target) {
        return jsonText(
          { ok: false, error: `Unknown or unauthorized tool: "${toolName}". Use catalog_search first.` },
          true,
        );
      }

      const candidateArgs = rawArgs.arguments ?? rawArgs.args ?? {};
      if (candidateArgs === null || typeof candidateArgs !== 'object' || Array.isArray(candidateArgs)) {
        return jsonText({ ok: false, error: '"arguments" must be a JSON object.' }, true);
      }
      const toolArgs = candidateArgs as Record<string, unknown>;

      // 1. Enforce server permission boundaries (paths, commands, network).
      const permDecision = checkPermissions(toolName, toolArgs, options.permissions);
      if (!permDecision.allowed) {
        return jsonText({ ok: false, error: permDecision.reason ?? 'Permission denied.' }, true);
      }

      // 2. Enforce pre-execution risky-tool simulation guard (HIP-1347).
      let simulation: RiskSimulationResult | undefined;
      if (enforceGuard) {
        const action = typeof toolArgs.action === 'string' ? toolArgs.action : undefined;
        simulation = simulateToolExecution(
          { tool: toolName, action, args: toolArgs },
          options.simulationContext,
        );
        if (
          simulation.verdict === 'block' ||
          (options.strictSecurityGuard && simulation.verdict === 'confirm')
        ) {
          return jsonText(
            {
              ok: false,
              error: `Security guard ${simulation.verdict}ed execution of "${toolName}"`,
              verdict: simulation.verdict,
              riskLevel: simulation.riskLevel,
              categories: simulation.categories,
              rationale: simulation.rationale,
            },
            true,
          );
        }
      }

      // 3. Enforce caller-supplied authorization/RBAC hook.
      if (options.authorize) {
        const decision = await options.authorize(toolName, toolArgs, simulation);
        if (!decision.allowed) {
          return jsonText(
            { ok: false, error: decision.reason ?? `Authorization denied for tool "${toolName}".` },
            true,
          );
        }
      }

      // 4. Delegate to the underlying tool handler (all tool-local validation/auth runs verbatim).
      try {
        return await target.handler(toolArgs);
      } catch (error: any) {
        return jsonText(
          { ok: false, error: `Error executing ${target.name}: ${error?.message ?? String(error)}` },
          true,
        );
      }
    },
  };

  const whoamiTool: Tool = {
    name: 'whoami',
    description: 'Return active caller identity, profile mode, and catalog summary (never exposes tokens).',
    inputSchema: {
      type: 'object',
      properties: {},
      required: [],
    },
    handler: async (): Promise<ToolResult> => {
      const identity = options.identityProvider ? options.identityProvider() : resolveDefaultIdentity();
      return jsonText({
        ok: true,
        profile: 'code-mode',
        exposedTools: [...CODE_MODE_TOOL_NAMES],
        catalogSize: catalog.length,
        identity,
      });
    },
  };

  return [catalogSearchTool, catalogLoadTool, executeTool, whoamiTool];
}
