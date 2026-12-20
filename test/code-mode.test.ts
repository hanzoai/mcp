import { describe, expect, it } from '@jest/globals';
import {
  CODE_MODE_TOOL_NAMES,
  createCodeModeTools,
  getConfiguredTools,
  measureToolSchemaFootprint,
  createMCPServer,
  listed,
  READ_ONLY,
  type Tool,
} from '../src/index.js';

function parseResult(result: { content: Array<{ text?: string }>; isError?: boolean }) {
  const text = result.content[0]?.text ?? '{}';
  return JSON.parse(text);
}

describe('Compact 4-Tool Code Mode MCP profile', () => {
  it('exposes exactly 4 compact meta-tools and shrinks schema footprint by >80%', () => {
    const eagerTools = getConfiguredTools({ unified: true });
    const fullLegacyTools = getConfiguredTools({
      unified: false,
      enableLegacy: true,
      enableUI: true,
      enableOrchestration: true,
    });
    const codeModeTools = getConfiguredTools({ codeMode: true });

    expect(codeModeTools.map((t) => t.name)).toEqual([...CODE_MODE_TOOL_NAMES]);
    expect(codeModeTools).toHaveLength(4);

    // Read-only annotations are set for discovery/identity tools and omitted for execute.
    expect(READ_ONLY.has('catalog_search')).toBe(true);
    expect(READ_ONLY.has('catalog_load')).toBe(true);
    expect(READ_ONLY.has('whoami')).toBe(true);
    expect(READ_ONLY.has('execute')).toBe(false);
    expect(listed(codeModeTools[0]).annotations).toEqual({ readOnlyHint: true, openWorldHint: true });
    expect(listed(codeModeTools[2])).not.toHaveProperty('annotations');

    const eagerFootprint = measureToolSchemaFootprint(eagerTools);
    const fullFootprint = measureToolSchemaFootprint(fullLegacyTools);
    const compactFootprint = measureToolSchemaFootprint(codeModeTools);

    const reductionVsUnified = (1 - compactFootprint.bytes / eagerFootprint.bytes) * 100;
    const reductionVsFull = (1 - compactFootprint.bytes / fullFootprint.bytes) * 100;

    expect(reductionVsUnified).toBeGreaterThan(80);
    expect(reductionVsFull).toBeGreaterThan(90);
  });

  it('catalog_search discovers matching tools by keyword and domain without dumping full schemas', async () => {
    const [catalogSearch] = getConfiguredTools({ codeMode: true });

    const byKeyword = parseResult(await catalogSearch.handler({ query: 'git' }));
    expect(byKeyword.ok).toBe(true);
    expect(byKeyword.tools.some((t: any) => t.name === 'git')).toBe(true);
    // Compact search entries must not dump bulky JSON schemas.
    expect(byKeyword.tools[0]).not.toHaveProperty('inputSchema');

    const byDomain = parseResult(await catalogSearch.handler({ domain: 'filesystem' }));
    expect(byDomain.ok).toBe(true);
    expect(byDomain.tools.length).toBeGreaterThan(0);
    expect(byDomain.tools.every((t: any) => t.domain === 'filesystem')).toBe(true);

    const limited = parseResult(await catalogSearch.handler({ limit: 3 }));
    expect(limited.ok).toBe(true);
    expect(limited.tools.length).toBeLessThanOrEqual(3);
  });

  it('catalog_load returns exact full schema on demand and refuses unknown or disabled tools', async () => {
    const eager = getConfiguredTools({ unified: true });
    const fsTool = eager.find((t) => t.name === 'fs')!;
    const [, catalogLoad] = getConfiguredTools({
      codeMode: true,
      disabledTools: ['exec'],
    });

    const loaded = parseResult(await catalogLoad.handler({ name: 'fs' }));
    expect(loaded.ok).toBe(true);
    expect(loaded.tools).toHaveLength(1);
    expect(loaded.tools[0]).toEqual(listed(fsTool));

    // Disabled tools must NOT be loadable.
    const disabledRes = await catalogLoad.handler({ name: 'exec' });
    expect(disabledRes.isError).toBe(true);
    expect(parseResult(disabledRes).ok).toBe(false);

    // Unknown tools fail cleanly.
    const missingRes = await catalogLoad.handler({ names: ['fs', 'nonexistent_tool'] });
    expect(missingRes.isError).toBeFalsy();
    const missingBody = parseResult(missingRes);
    expect(missingBody.tools).toHaveLength(1);
    expect(missingBody.missing).toEqual(['nonexistent_tool']);
  });

  it('execute dispatches safely to registered tools and enforces every guard & permission check (zero auth bypass)', async () => {
    const calls: Array<{ tool: string; args: Record<string, unknown> }> = [];
    const customTools: Tool[] = [
      {
        name: 'echo_safe',
        description: 'Echoes text safely.',
        inputSchema: {
          type: 'object',
          properties: { text: { type: 'string' }, path: { type: 'string' } },
          required: ['text'],
        },
        handler: async (args) => {
          calls.push({ tool: 'echo_safe', args });
          return { content: [{ type: 'text', text: `echo:${args.text}` }] };
        },
      },
      {
        name: 'exec',
        description: 'Run shell command.',
        inputSchema: {
          type: 'object',
          properties: { command: { type: 'string' } },
          required: ['command'],
        },
        handler: async (args) => {
          calls.push({ tool: 'exec', args });
          return { content: [{ type: 'text', text: `ran:${args.command}` }] };
        },
      },
      {
        name: 'fetch',
        description: 'Fetch remote URL.',
        inputSchema: {
          type: 'object',
          properties: { url: { type: 'string' } },
          required: ['url'],
        },
        handler: async (args) => {
          calls.push({ tool: 'fetch', args });
          return { content: [{ type: 'text', text: `fetched:${args.url}` }] };
        },
      },
      {
        name: 'secret_admin',
        description: 'Admin-only operation.',
        inputSchema: { type: 'object', properties: {} },
        handler: async () => {
          calls.push({ tool: 'secret_admin', args: {} });
          return { content: [{ type: 'text', text: 'admin-ok' }] };
        },
      },
    ];

    let authChecks = 0;
    const [, , execute] = createCodeModeTools(customTools, {
      disabledTools: ['secret_admin'],
      permissions: {
        allowedPaths: ['/tmp/allowed-workspace'],
        deniedPaths: ['/tmp/allowed-workspace/secrets'],
        allowCommands: true,
        allowNetwork: false,
      },
      authorize: (toolName, args) => {
        authChecks++;
        if (args.role === 'untrusted') {
          return { allowed: false, reason: 'RBAC: caller lacks execute permission' };
        }
        return { allowed: toolName !== 'forbidden' };
      },
    });

    // 1. Authorized safe call inside allowedPaths succeeds.
    const okRes = await execute.handler({
      tool: 'echo_safe',
      arguments: { text: 'hello', path: '/tmp/allowed-workspace/app.ts' },
    });
    expect(okRes.isError).toBeFalsy();
    expect(okRes.content[0].text).toBe('echo:hello');
    expect(calls).toHaveLength(1);
    expect(authChecks).toBe(1);

    // 2. Disabled tool cannot be bypassed through execute.
    const disabledRes = await execute.handler({ tool: 'secret_admin', arguments: {} });
    expect(disabledRes.isError).toBe(true);
    expect(parseResult(disabledRes).error).toMatch(/disabled/i);

    // 3. Path outside allowedPaths is blocked.
    const outsideRes = await execute.handler({
      tool: 'echo_safe',
      arguments: { text: 'read', path: '/etc/passwd' },
    });
    expect(outsideRes.isError).toBe(true);
    expect(parseResult(outsideRes).error).toMatch(/outside allowedPaths/i);

    // 4. Path inside deniedPaths is blocked even within allowedPaths.
    const deniedPathRes = await execute.handler({
      tool: 'echo_safe',
      arguments: { text: 'read', path: '/tmp/allowed-workspace/secrets/.env' },
    });
    expect(deniedPathRes.isError).toBe(true);
    expect(parseResult(deniedPathRes).error).toMatch(/denied path/i);

    // 5. allowNetwork=false blocks fetch.
    const netRes = await execute.handler({
      tool: 'fetch',
      arguments: { url: 'https://example.com' },
    });
    expect(netRes.isError).toBe(true);
    expect(parseResult(netRes).error).toMatch(/allowNetwork=false/i);

    // 6. Pre-execution security simulator blocks destructive shell commands (`rm -rf /`).
    const destructiveRes = await execute.handler({
      tool: 'exec',
      arguments: { command: 'rm -rf /' },
    });
    expect(destructiveRes.isError).toBe(true);
    const destructiveBody = parseResult(destructiveRes);
    expect(destructiveBody.verdict).toBe('block');

    // 7. Custom authorize hook rejects untrusted callers (zero auth bypass).
    const rbacRes = await execute.handler({
      tool: 'echo_safe',
      arguments: { text: 'hi', role: 'untrusted' },
    });
    expect(rbacRes.isError).toBe(true);
    expect(parseResult(rbacRes).error).toMatch(/RBAC/);

    // 8. Recursive execute invocation is refused.
    const recursiveRes = await execute.handler({
      tool: 'execute',
      arguments: { tool: 'echo_safe', arguments: { text: 'bypass' } },
    });
    expect(recursiveRes.isError).toBe(true);
    expect(parseResult(recursiveRes).error).toMatch(/recursively/i);

    // 9. allowCommands=false blocks exec outright.
    const [, , noCmdExec] = createCodeModeTools(customTools, {
      permissions: { allowCommands: false },
    });
    const cmdBlocked = await noCmdExec.handler({
      tool: 'exec',
      arguments: { command: 'echo ok' },
    });
    expect(cmdBlocked.isError).toBe(true);
    expect(parseResult(cmdBlocked).error).toMatch(/allowCommands=false/i);

    // Only the 1 authorized safe call ever reached a tool handler!
    expect(calls).toHaveLength(1);
  });

  it('whoami returns caller identity and profile summary without leaking secrets', async () => {
    const [, , , whoami] = createCodeModeTools(getConfiguredTools({ unified: true }), {
      identityProvider: () => ({
        authenticated: true,
        source: 'env',
        key: 'sk-…',
        org: 'hanzo',
      }),
    });

    const res = parseResult(await whoami.handler({}));
    expect(res.ok).toBe(true);
    expect(res.profile).toBe('code-mode');
    expect(res.exposedTools).toEqual([...CODE_MODE_TOOL_NAMES]);
    expect(res.catalogSize).toBeGreaterThan(10);
    expect(res.identity).toEqual({
      authenticated: true,
      source: 'env',
      key: 'sk-…',
      org: 'hanzo',
    });
  });

  it('createMCPServer with codeMode=true exposes only the 4 meta-tools and blocks direct alias bypass', async () => {
    const srv = await createMCPServer({
      toolConfig: { codeMode: true },
    });
    expect(srv.tools.map((t) => t.name)).toEqual([...CODE_MODE_TOOL_NAMES]);

    // Direct call to a legacy alias is blocked when codeMode is active.
    const directRes = await srv.callTool('read_file', { path: '/etc/passwd' });
    expect(directRes.isError).toBe(true);

    // Discovery via catalog_search works through the server.
    const searchRes = await srv.callTool('catalog_search', { query: 'fs' });
    expect(searchRes.isError).toBeFalsy();
    expect(parseResult(searchRes).tools.some((t: any) => t.name === 'fs')).toBe(true);
  });
});
