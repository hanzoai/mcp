/**
 * Core types for Hanzo MCP
 */

export interface Tool {
  name: string;
  description: string;
  inputSchema: {
    type: 'object';
    properties: Record<string, any>;
    required?: string[];
    additionalProperties?: boolean;
  };
  handler: (args: any, ctx?: Ctx) => Promise<ToolResult>;
}

/** What one request carries besides its arguments. */
export interface Ctx {
  /** Fires when the client cancels. */
  signal?: AbortSignal;
  /** Sends `notifications/progress`; absent when the client sent no token. */
  progress?: (n: number, message: string) => void;
}

/** The `Ctx` of an SDK `tools/call` request. */
export function ctxOf(request: any, extra: any): Ctx {
  const token = request.params._meta?.progressToken;
  return {
    signal: extra?.signal,
    progress:
      token === undefined
        ? undefined
        : (progress, message) =>
            void extra
              .sendNotification({ method: 'notifications/progress', params: { progressToken: token, progress, message } })
              .catch(() => undefined),
  };
}

/**
 * The tools that read or hand work to Hanzo's models and indexes, and change nothing on
 * this machine, listed with `readOnlyHint`. A client that asks before any tool that may write calls
 * these without asking: Codex, Hanzo Dev and Open Interpreter refuse every unannotated call in a
 * run that never asks. `llm`'s one write is the rating its `feedback` gives an answer it returned.
 */
export const READ_ONLY = new Set([
  'llm', 'think', 'code_search', 'code_context', 'code_ask',
  'catalog_search', 'catalog_load', 'whoami',
]);

/** A tool as MCP lists it: its name, description and schema, and whether it only reads. */
export function listed(tool: Tool) {
  return {
    name: tool.name,
    description: tool.description,
    inputSchema: tool.inputSchema,
    ...(READ_ONLY.has(tool.name) ? { annotations: { readOnlyHint: true, openWorldHint: true } } : {}),
  };
}

export interface ToolResult {
  [key: string]: unknown;
  content: Array<{
    type: 'text' | 'image' | 'resource';
    text?: string;
    data?: string;
    mimeType?: string;
    uri?: string;
  }>;
  isError?: boolean;
  _meta?: Record<string, unknown>;
}

export interface MCPServerConfig {
  name: string;
  version: string;
  tools?: Tool[];
  systemPrompt?: string;
  projectPath?: string;
  permissions?: {
    allowedPaths?: string[];
    deniedPaths?: string[];
    allowCommands?: boolean;
    allowNetwork?: boolean;
  };
}

export interface SearchResult {
  file: string;
  line?: number;
  column?: number;
  match: string;
  context?: string;
}

export interface FileInfo {
  path: string;
  size: number;
  isDirectory: boolean;
  isFile: boolean;
  lastModified: Date;
  permissions?: string;
}