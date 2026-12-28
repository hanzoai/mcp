/**
 * computer — the desktop, through the one engine (HIP-0300).
 *
 * Nothing here sees or touches the screen. Every action goes to the holder of
 * the seat, `desktop/<host>/computer` on the login's ZAP router, and its answer
 * `{ok, data, error}` comes back as it was given. With no holder on the router
 * the installed native `hanzo-mcp` is run over stdio for that one call. This
 * file decides nothing: no retry, no approval. `gimp` is image scripting, not
 * desktop control, and stays local.
 */

import { spawn } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import * as readline from 'node:readline';
import { Tool, ToolResult } from '../types/index.js';
import * as zap from '../zap.js';
import { gimpTool } from './gimp.js';

export interface Answer { ok: boolean; data: any; error: any }

/** A held step waits for the person, so a call may take minutes. */
const WAIT = 120_000;
const HOLDER = /^desktop\/[^/]+\/computer$/;
export const MISSING = 'computer control needs hanzo-mcp, which is not installed: run `hanzo upgrade mcp`';

function parse(text: unknown): Answer {
  try {
    const a = JSON.parse(String(text));
    if (typeof a?.ok === 'boolean') return a;
  } catch { /* said below */ }
  throw new Error(`computer: the engine did not answer {ok, data, error}; update it with \`hanzo upgrade mcp\`: ${String(text).slice(0, 200)}`);
}

/** The seat's holder, if the router has one. No router means no holder. */
async function holder(): Promise<string | null> {
  try {
    const nodes = await zap.getSeat().nodes();
    return nodes.find((n) => n.role === 'provider' && HOLDER.test(n.id))?.id ?? null;
  } catch (e: any) {
    if (e?.message === zap.NO_ROUTER) return null;
    throw e;
  }
}

/**
 * The installed native `hanzo-mcp`. This package's own `hanzo-mcp` is a script,
 * and running it here would run this again, so a script is never taken.
 */
export function native(dirs: string[], name = process.platform === 'win32' ? 'hanzo-mcp.exe' : 'hanzo-mcp'): string | null {
  for (const dir of dirs) {
    const file = path.join(dir, name);
    try {
      const fd = fs.openSync(file, 'r');
      const head = Buffer.alloc(2);
      const n = fs.readSync(fd, head, 0, 2, 0);
      fs.closeSync(fd);
      if (n === 2 && head.toString() !== '#!') return file;
    } catch { /* not here */ }
  }
  return null;
}

const dirs = () => [
  ...(process.env.PATH ?? '').split(path.delimiter).filter(Boolean),
  path.join(process.env.HOME || os.homedir(), '.local', 'bin'),
  path.join(process.env.HOME || os.homedir(), '.hanzo', 'bin'),
];

/** One `tools/call computer` on `bin` over stdio; it takes the seat and lets go. */
export function once(bin: string, args: Record<string, unknown>, ms = WAIT): Promise<Answer> {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, ['--tools', 'computer'], { stdio: ['pipe', 'pipe', 'ignore'] });
    let done = false;
    const finish = (e: Error | null, a?: Answer) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      child.stdin.end();
      child.kill();
      e ? reject(e) : resolve(a!);
    };
    const timer = setTimeout(() => finish(new Error('computer: hanzo-mcp did not answer')), ms);
    const say = (m: object) => child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');
    child.on('error', (e) => finish(e));
    child.on('close', () => finish(new Error('computer: hanzo-mcp exited without answering')));
    child.stdin.on('error', () => {});
    readline.createInterface({ input: child.stdout }).on('line', (line) => {
      let m: any;
      try { m = JSON.parse(line); } catch { return; }
      if (m.id === 1) {
        say({ method: 'notifications/initialized' });
        say({ id: 2, method: 'tools/call', params: { name: 'computer', arguments: args } });
      } else if (m.id === 2) {
        if (m.error) return finish(new Error(`computer: ${m.error.message}`));
        try { finish(null, parse(m.result?.content?.[0]?.text)); } catch (e) { finish(e as Error); }
      }
    });
    say({ id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'hanzo-mcp-ts', version: '1' } } });
  });
}

/** `action` on the seat. */
export async function computer(action: string, args: Record<string, unknown> = {}): Promise<Answer> {
  const to = await holder();
  if (to) return parse(await zap.route(to, action, { args: JSON.stringify(args) }, WAIT));
  const bin = native(dirs());
  if (!bin) throw new Error(MISSING);
  return once(bin, { ...args, action });
}

function result(action: string, a: Answer): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: a.ok, data: a.data ?? null, error: a.error ?? null, meta: { tool: 'computer', action } }, null, 2) }],
    ...(a.ok ? {} : { isError: true }),
  };
}

const ints = ['x', 'y', 'start_x', 'start_y', 'end_x', 'end_y', 'dx', 'dy', 'amount', 'width', 'height'];
const strings = ['text', 'key', 'title', 'app', 'name', 'op'];

export const computerTool: Tool = {
  name: 'computer',
  description:
    'The desktop, through the one engine. Pointer: click, double_click, right_click, middle_click, move, move_relative, drag, drag_relative, scroll. ' +
    'Keys: type, write, press, key_down, key_up, hotkey. Screen: screenshot, screenshot_region, get_pixel, screen_size, get_screens, position. ' +
    'Windows: get_active_window, list_windows, focus_window, minimize_window, maximize_window, resize_window, move_window, close_window, open_app. ' +
    'Controls: look, act. In words: ask. State: status, history, stop, mode, info, health. Also batch, sleep, and gimp image scripting. ' +
    'Changing an application needs the person\'s permission; a refusal says why.',
  inputSchema: {
    type: 'object',
    properties: {
      action: { type: 'string', description: 'The action, one of those above' },
      ...Object.fromEntries(ints.map((k) => [k, { type: 'integer' }])),
      ...Object.fromEntries(strings.map((k) => [k, { type: 'string' }])),
      keys: { type: 'array', items: { type: 'string' }, description: 'hotkey: keys held together' },
      button: { type: 'string', enum: ['left', 'right', 'middle'] },
      region: { type: 'array', items: { type: 'integer' }, description: 'screenshot: [x, y, width, height]' },
      window: { type: 'integer', description: 'look: window id' },
      input: { type: 'object', description: 'act: {"act":"press","element":id} and the like' },
      actions: { type: 'array', items: { type: 'object' }, description: 'batch' },
      value: { description: 'sleep seconds, or the mode' },
      path: { type: 'string', description: 'screenshot file, or gimp image' },
      gimp_action: {
        type: 'string',
        enum: ['version', 'open', 'export', 'pdb_call', 'new_image', 'image_info', 'list_procedures', 'flatten'],
      },
      image_id: { type: 'number', description: 'gimp image id' },
      procedure: { type: 'string', description: 'gimp PDB procedure' },
      args: { type: 'array', items: {}, description: 'gimp PDB positional args' },
    },
    required: ['action'],
  },
  handler: async (input: any = {}): Promise<ToolResult> => {
    const action = String(input.action || 'info').trim().toLowerCase();
    if (action === 'gimp') {
      return gimpTool.handler({ ...input, action: input.gimp_action || input.sub_action || 'version' });
    }
    const { action: _, path: file, ...args } = input;
    // A picture goes to a file, not into the caller's context.
    if (action === 'screenshot' || action === 'screenshot_region') {
      const dir = path.join(os.homedir(), '.hanzo', 'screenshots');
      args.name ??= file ?? path.join(dir, `screen-${Date.now()}.png`);
      if (args.name.startsWith(dir)) fs.mkdirSync(dir, { recursive: true });
    }
    try {
      return result(action, await computer(action, args));
    } catch (e: any) {
      return result(action, { ok: false, data: null, error: { code: 'UNREACHABLE', message: e?.message || String(e) } });
    }
  },
};

export const computerTools: Tool[] = [computerTool];
