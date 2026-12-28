/**
 * computer — the desktop, through the one engine (HIP-0300).
 *
 * Nothing here sees or touches the screen. Every call goes to the installed
 * native `hanzo-mcp` over stdio, and its answer comes back as it was given;
 * whether an action is done there or by the holder of the seat is decided there.
 * The process is kept, so an element `look` named is still there for `act`.
 *
 * `computer.json` is the native tool's input schema; a test in the Rust crate
 * fails when the two differ.
 */

import { ChildProcess, spawn } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import * as readline from 'node:readline';
import { Tool, ToolResult } from '../types/index.js';
import schema from './computer.json';

/** A held step waits for the person, so a call may take minutes. */
const WAIT = 120_000;
export const MISSING = 'computer control needs hanzo-mcp, which is not installed: run `hanzo cloud upgrade mcp`.';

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

interface Waiting { resolve(message: any): void; reject(error: Error): void }

/** One running `hanzo-mcp`, spoken to over stdio. */
export class Engine {
  ended = false;
  private readonly child: ChildProcess;
  private readonly waiting = new Map<number, Waiting>();
  private readonly ready: Promise<void>;
  private last = 0;

  constructor(bin: string) {
    this.child = spawn(bin, ['--tools', 'computer'], { stdio: ['pipe', 'pipe', 'ignore'] });
    this.child.on('error', (e) => this.end(e));
    this.child.on('close', () => this.end(new Error('computer: hanzo-mcp exited without answering')));
    this.child.stdin!.on('error', () => {});
    readline.createInterface({ input: this.child.stdout! }).on('line', (line) => {
      try {
        const message = JSON.parse(line);
        this.waiting.get(message.id)?.resolve(message);
      } catch { /* not an answer */ }
    });
    // Idle, it does not hold this process open; a call in hand does, by its timer.
    this.child.unref();
    (this.child.stdin as any).unref?.();
    (this.child.stdout as any).unref?.();
    this.ready = this.request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'hanzo-mcp-ts', version: '1' } }, WAIT)
      .then(() => this.say({ method: 'notifications/initialized' }));
    this.ready.catch(() => {});
  }

  /** `tools/call computer` with `args`: the MCP result, as it was given. */
  async call(args: Record<string, unknown>, ms = WAIT): Promise<ToolResult> {
    await this.ready;
    return this.request('tools/call', { name: 'computer', arguments: args }, ms);
  }

  close(): void {
    this.end(new Error('computer: closed'));
  }

  private say(message: object): void {
    this.child.stdin!.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
  }

  private request(method: string, params: object, ms: number): Promise<any> {
    if (this.ended) return Promise.reject(new Error('computer: hanzo-mcp exited without answering'));
    const id = ++this.last;
    return new Promise((resolve, reject) => {
      // A stuck engine answers nothing after it either, so it is let go.
      const timer = setTimeout(() => this.end(new Error('computer: hanzo-mcp did not answer')), ms);
      const done = () => { clearTimeout(timer); this.waiting.delete(id); };
      this.waiting.set(id, {
        resolve: (m) => { done(); m.error ? reject(new Error(`computer: ${m.error.message}`)) : resolve(m.result); },
        reject: (e) => { done(); reject(e); },
      });
      this.say({ id, method, params });
    });
  }

  private end(error: Error): void {
    if (this.ended) return;
    this.ended = true;
    this.child.stdin!.end();
    this.child.kill();
    for (const w of [...this.waiting.values()]) w.reject(error);
  }
}

let engine: Engine | null = null;

const failed = (text: string): ToolResult => ({ content: [{ type: 'text', text }], isError: true });

export const computerTool: Tool = {
  name: 'computer',
  description:
    'The desktop, through the native engine: pointer, keys, screen, windows, controls (look, act), ' +
    'requests in words (ask), the terminals and agents of your computers, and gimp image scripting.',
  inputSchema: schema as Tool['inputSchema'],
  handler: async (input: any = {}): Promise<ToolResult> => {
    const args = { ...input };
    // A picture goes to a file, not into the caller's context.
    if (String(args.action).startsWith('screenshot') && !args.name && !args.path) {
      const dir = path.join(os.homedir(), '.hanzo', 'screenshots');
      fs.mkdirSync(dir, { recursive: true });
      args.name = path.join(dir, `screen-${Date.now()}.png`);
    }
    try {
      if (!engine || engine.ended) {
        const bin = native(dirs());
        if (!bin) return failed(MISSING);
        engine = new Engine(bin);
      }
      return await engine.call(args);
    } catch (e: any) {
      return failed(e?.message || String(e));
    }
  },
};

export const computerTools: Tool[] = [computerTool];
