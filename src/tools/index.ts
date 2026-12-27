/**
 * Tool registry for Hanzo MCP — HIP-0300 Unified Architecture
 *
 * Default: 8 core + optional tools (fs, shell, repl, code, git, fetch, workspace, ui + think, llm, memory, hanzo, plan, tasks, mode)
 * Legacy: Individual tools (read, write, edit, bash, etc.) available via enableLegacy
 */

import { Tool } from '../types/index.js';
import { registerTool, getAllRegisteredTools } from './tool-registry.js';
import {
  createCodeModeTools,
  measureToolSchemaFootprint,
  CODE_MODE_TOOL_NAMES,
  type CodeModeOptions,
  type CodeModeAuthDecision,
  type CodeModeToolName,
} from './code-mode.js';

// HIP-0300 unified tools
import {
  allUnifiedTools,
  CANONICAL_TOOL_NAMES,
  coreTools as unifiedCoreTools,
  legacyAliasTools,
  legacyToolAliasMap,
  optionalTools,
} from './unified/index.js';
import { fsTool } from './unified/fs.js';
import { execTool } from './unified/exec.js';
import { codeTool } from './unified/code.js';
import { fetchTool } from './unified/fetch.js';
import { workspaceTool } from './unified/workspace.js';
import { hanzoTool } from './unified/hanzo.js';
import {
  kaiToolSelectTool,
  kaiNextActionTool,
  kaiCommandGuardTool,
  kaiRecoverTool,
} from './kai.js';

// Opt-in Beta Safe surface: deterministic tool resolution, approved actions, loop breaker, command guard
export const betaSafeTools: Tool[] = [
  ...unifiedCoreTools,
  kaiToolSelectTool,
  kaiNextActionTool,
  kaiCommandGuardTool,
  kaiRecoverTool,
];

// Individual tools (legacy, available for backwards compat)
import { fileTools } from './file-ops.js';
import { searchTools } from './search.js';
import { shellTools } from './shell.js';
import { editTools } from './edit.js';
import { thinkTools as aiTools } from './think.js';
import { astTools } from './ast-search.js';
import { vectorTools } from './vector-search.js';
import { tasksTools as todoTools } from './tasks.js';
import { modePresetTools } from './mode-preset.js';
import { cloudTools } from './cloud.js';
import { gitTools as vcsTools } from './git.js';
import { gimpTools } from './gimp.js';
import { refactorTools } from './refactor.js';
import { memoryTools } from './memory.js';
import { planTools } from './plan.js';

// UI tools
import { uiTools } from '../ui/ui-tools.js';
import { multiFrameworkTools } from '../ui/multi-framework-tools.js';
import { autoguiTools } from '../autogui/tools/autogui-tools.js';
import { orchestrationTools } from '../orchestration/agent-tools.js';
import HanzoDesktopTool from './hanzo-desktop.js';
import PlaywrightControlTool from './playwright-control.js';
import { unifiedUITool } from './unified-ui.js';
import { uiRegistryTools } from './ui-registry.js';
import { githubUITools } from './ui-github-api.js';

// Community tools (opt-in)
import { cryptuonCommunityTools } from './community/cryptuon/index.js';

// Desktop automation tools
export const desktopTools: Tool[] = [
  new HanzoDesktopTool(),
  new PlaywrightControlTool()
];

// Legacy individual tools
export const legacyCoreTools: Tool[] = [
  ...fileTools,
  ...searchTools,
  ...shellTools,
  ...editTools
];

// HIP-0300 canonical surface (default)
export const coreTools = unifiedCoreTools;

// All tools — HIP-0300 unified surface
export const allTools: Tool[] = allUnifiedTools;

// Register all tools
allTools.forEach(tool => registerTool(tool));

// Tool maps
export const coreToolMap = new Map<string, Tool>(coreTools.map(tool => [tool.name, tool]));
export const toolMap = new Map<string, Tool>(allTools.map(tool => [tool.name, tool]));

// Re-export unified tools
export { fsTool, execTool, codeTool, fetchTool, workspaceTool, hanzoTool };
export {
  allUnifiedTools,
  CANONICAL_TOOL_NAMES,
  legacyAliasTools,
  legacyToolAliasMap,
  optionalTools,
  computerTool,
  computerTools,
  codingTool,
  codingTools,
  researchTool,
  researchTools,
  replTool,
  replTools,
  rsiTool,
  rsiTools,
  skillsTool,
  skillsTools,
  zooTool,
  zooTools,
  ZOO_ACTIONS,
  ZOO_SPECIES,
  trackerTool,
} from './unified/index.js';

// Re-export legacy tools (for backwards compat imports)
export { fileTools } from './file-ops.js';
export { searchTools } from './search.js';
export { shellTools } from './shell.js';
export { editTools } from './edit.js';
export { thinkTools as aiTools, thinkTools } from './think.js';
export { astTools } from './ast-search.js';
export { vectorTools } from './vector-search.js';
export { tasksTools as todoTools, tasksTools } from './tasks.js';
export { modePresetTools, modeUtils } from './mode-preset.js';
export { cloudTools, operations as cloudOperations } from './cloud.js';
export { gitTools as vcsTools } from './git.js';
export { gimpTools, gimpTool } from './gimp.js';
export { codeIntelTools, codeSearchTool, codeContextTool, codeAskTool, codeIndexTool } from './code-intel.js';
export { trackerTools, trackerBoardsTool, trackerIssuesTool, trackerCreateTool, trackerUpdateTool } from './tracker.js';
export {
  kaiTools,
  kaiDecideTool,
  kaiChoiceTool,
  kaiScoreTool,
  kaiNoulTool,
  kaiAgentStepTool,
  kaiAgentTools,
  kaiPurposeBuiltTools,
  kai8Tools,
  kaiToolSelectTool,
  kaiNextActionTool,
  kaiCommandGuardTool,
  kaiInjectionScreenTool,
  kaiExtractTool,
  kaiLogTriageTool,
  kaiRecoverTool,
} from './kai.js';
export { kaiCompactTool } from './compact.js';
export { kaiActionTool, kaiActionTools } from './kai-action.js';
export { llmTools, llmTool } from './llm.js';
export { browserTools, browserTool, browserReadTool, cdpTool, diagnoseBrowserError } from './browser.js';
export { packageTools, npxTool, uvxTool, jqTool } from './packages.js';
export { vaultTools, vaultTool } from './vault.js';
export { connectorsTools, connectorsTool, CONNECTORS, COMPATIBLE_16_APPS } from './connectors.js';
export { crmTools, crmTool, CRM_OBJECTS, CRM_ACTIONS, resolveCrmObject } from './crm.js';
export {
  APP_CATALOG,
  APP_ACTIONS,
  APP_RUNTIME_BINDINGS,
  buildLaunchLinks,
  resolveApp,
  listApps,
  getAppInfo,
  routeApp,
  getAppStatus,
  getAppCoverage,
  enrollLocalApp,
  revokeLocalApp,
  handleAppRegistryAction,
} from './app-registry.js';
export { RESEARCH_ACTIONS, SCIENCE_RESEARCH_ACTIONS, FLOW_EVENTS_PATH } from './research.js';
export { REPL_LANGS, parseReplLang, resetReplSession, resetAllReplSessions } from './repl.js';
export { RSI_ACTIONS, exactMcNemarPValue } from './rsi.js';
export { refactorTools } from './refactor.js';
export { memoryTools } from './memory.js';
export { planTools } from './plan.js';
export { uiTools } from '../ui/ui-tools.js';
export { autoguiTools } from '../autogui/tools/autogui-tools.js';
export { orchestrationTools } from '../orchestration/agent-tools.js';
export { uiRegistryTools } from './ui-registry.js';
export { githubUITools } from './ui-github-api.js';
export { registerTool, getAllRegisteredTools } from './tool-registry.js';

// Community tools (opt-in)
export { cryptuonCommunityTools } from './community/cryptuon/index.js';

// Compact 4-tool Code Mode MCP profile (opt-in)
export {
  createCodeModeTools,
  measureToolSchemaFootprint,
  CODE_MODE_TOOL_NAMES,
};
export type { CodeModeOptions, CodeModeAuthDecision, CodeModeToolName };

// Tool configuration
export interface ToolConfig {
  /** Use HIP-0300 unified tools (default: true) */
  unified?: boolean;
  /** Opt-in compact 4-tool Code Mode surface (`catalog_search`, `catalog_load`, `execute`, `whoami`) */
  codeMode?: boolean;
  /** Options controlling Code Mode permissions, security guard, and custom authorization */
  codeModeOptions?: CodeModeOptions;
  /** Offer only the safe beta tools (core + tool resolution, next action, command guard, loop breaker) */
  betaSafe?: boolean;
  /** Enable legacy individual tools instead */
  enableLegacy?: boolean;
  /** Offer only the core group of the unified surface */
  coreOnly?: boolean;
  enableCore?: boolean;
  enableAI?: boolean;
  enableAST?: boolean;
  enableVector?: boolean;
  enableTodo?: boolean;
  enableModes?: boolean;
  enableCloud?: boolean;
  enableVCS?: boolean;
  enableRefactor?: boolean;
  enableMemory?: boolean;
  enablePlan?: boolean;
  enableUI?: boolean;
  enableAutoGUI?: boolean;
  enableOrchestration?: boolean;
  enableUIRegistry?: boolean;
  enableGitHubUI?: boolean;
  enableDesktop?: boolean;
  /** Enable community cryptuon tools (tesseract.deploy/health_check/monitor, compress.solana). Off by default. */
  enableCommunityCryptuon?: boolean;
  dedupeTools?: boolean;
  enabledCategories?: string[];
  disabledTools?: string[];
  customTools?: Tool[];
}

export function resolveTool(tools: ReadonlyMap<string, Tool>, name: string, config: ToolConfig) {
  if (tools.has(name)) return tools.get(name);
  if (config.coreOnly || config.betaSafe || config.codeMode || config.disabledTools?.includes(name)) return;
  if (name === 'exec' && tools.get('shell') !== execTool) return;
  return legacyToolAliasMap.get(name);
}

function dedupeByName(tools: Tool[]): Tool[] {
  const seen = new Set<string>();
  return tools.filter(t => { if (seen.has(t.name)) return false; seen.add(t.name); return true; });
}

/**
 * Get tools based on configuration.
 * Default: HIP-0300 unified surface (fs, shell, repl, code, git, fetch, workspace, ui, think, llm, memory, hanzo, plan, tasks, mode)
 */
export function getConfiguredTools(config: ToolConfig = {}): Tool[] {
  const {
    unified = true,
    betaSafe = false,
    enableLegacy = false,
    coreOnly = false,
    enableUI = false,
    enableAutoGUI = false,
    enableOrchestration = false,
    enableUIRegistry = false,
    enableGitHubUI = false,
    enableDesktop = false,
    enableCommunityCryptuon = false,
    dedupeTools = true,
    disabledTools = [],
    customTools = []
  } = config;

  if (config.codeMode) {
    const underlying = getConfiguredTools({ ...config, codeMode: false });
    return createCodeModeTools(underlying, {
      ...config.codeModeOptions,
      disabledTools: [
        ...(config.disabledTools ?? []),
        ...(config.codeModeOptions?.disabledTools ?? []),
      ],
    });
  }

  if (betaSafe) {
    let tools = [...betaSafeTools];
    if (disabledTools.length > 0) {
      const disabled = new Set(disabledTools);
      tools = tools.filter(t => !disabled.has(t.name));
    }
    return dedupeTools ? dedupeByName(tools) : tools;
  }

  let tools: Tool[];

  if (unified && !enableLegacy) {
    // HIP-0300 canonical surface
    tools = coreOnly ? [...unifiedCoreTools] : [...allUnifiedTools];
  } else {
    // Legacy individual tools
    const {
      enableCore = true,
      enableAI = true,
      enableAST = true,
      enableVector = true,
      enableTodo = true,
      enableModes = true,
      enableCloud = true,
      enableVCS = true,
      enableRefactor = true,
      enableMemory = true,
      enablePlan = true,
      enabledCategories = [],
    } = config;

    tools = [];
    if (enableCore) {
      if (enabledCategories.length > 0) {
        if (enabledCategories.includes('files')) tools.push(...fileTools);
        if (enabledCategories.includes('search')) tools.push(...searchTools);
        if (enabledCategories.includes('shell')) tools.push(...shellTools);
        if (enabledCategories.includes('edit')) tools.push(...editTools);
        if (enabledCategories.includes('desktop')) tools.push(...desktopTools);
      } else {
        tools.push(...legacyCoreTools);
      }
    }
    if (enableAI) tools.push(...aiTools);
    if (enableAST) tools.push(...astTools);
    if (enableVector) tools.push(...vectorTools);
    if (enableTodo) tools.push(...todoTools);
    if (enableModes) tools.push(...modePresetTools);
    if (enableCloud) tools.push(...cloudTools);
    if (enableVCS) tools.push(...vcsTools);
    if (enableRefactor) tools.push(...refactorTools);
    if (enableMemory) tools.push(...memoryTools);
    if (enablePlan) tools.push(...planTools);
  }

  // UI extensions
  if (enableUI) { tools.push(...uiTools, ...multiFrameworkTools); }
  if (enableAutoGUI) tools.push(...autoguiTools);
  if (enableOrchestration) tools.push(...orchestrationTools);
  if (enableUIRegistry) tools.push(...uiRegistryTools);
  if (enableGitHubUI) tools.push(...githubUITools);
  if (enableDesktop) tools.push(...desktopTools);

  // Community tools (opt-in)
  if (enableCommunityCryptuon) tools.push(...cryptuonCommunityTools);

  // Custom tools
  tools.push(...customTools);

  if (dedupeTools) tools = dedupeByName(tools);
  if (disabledTools.length > 0) {
    const disabled = new Set(disabledTools);
    if (disabled.has('exec')) disabled.add('shell');
    tools = tools.filter(t => !disabled.has(t.name));
  }

  return tools;
}
