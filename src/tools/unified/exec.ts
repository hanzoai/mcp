/**
 * exec — Unified process execution tool (HIP-0300)
 *
 * One tool for the Execution axis.
 * Actions: exec, ps, kill, logs
 */

import { exec, spawn } from 'child_process';
import { promisify } from 'util';
import { Tool } from '../../types/index.js';
import { npxTool, uvxTool } from '../packages.js';

const execAsync = promisify(exec);

type Entry = { process: any; stdout: string[]; stderr: string[]; exitCode?: number; started: string; command: string };
const processes = new Map<string, Entry>();
let procCounter = 0;

/** Spawn into the process table. `argv` runs with no shell (package runners
 *  like npx and uvx); `shell: true` runs a command string through the shell,
 *  exactly like foreground exec, so quoting and shell syntax mean the same
 *  thing backgrounded as they do in the foreground. */
function start(argv: string[], command: string, cwd?: string, env?: Record<string, string>, id = `proc_${++procCounter}`, shell = false) {
  const [cmd, ...rest] = argv;
  const childEnv = { ...process.env, ...env, HANZO_AGENT_EXEC: '1' };
  const proc = shell
    ? spawn(command, { cwd, detached: true, stdio: ['ignore', 'pipe', 'pipe'], env: childEnv, shell: true })
    : spawn(cmd, rest, { cwd, detached: true, stdio: ['ignore', 'pipe', 'pipe'], env: childEnv });
  const entry: Entry = { process: proc, stdout: [], stderr: [], exitCode: undefined, started: new Date().toISOString(), command };
  processes.set(id, entry);
  proc.stdout?.on('data', (d: Buffer) => entry.stdout.push(d.toString()));
  proc.stderr?.on('data', (d: Buffer) => entry.stderr.push(d.toString()));
  proc.on('error', (e: Error) => { entry.stderr.push(e.message); entry.exitCode = -1; });
  proc.on('close', (code: number | null) => { entry.exitCode ??= code ?? -1; });
  return { id, entry };
}

/** Run `argv` with no shell and wait up to `ms`: finished, its output; still
 *  going, it keeps running under the proc_id returned (exec ps, logs, wait,
 *  kill), as a package server started through npx or uvx does. */
export async function run(tool: string, argv: string[], cwd: string | undefined, ms: number) {
  const { id, entry } = start(argv, argv.join(' '), cwd);
  const done = await new Promise<boolean>((resolve) => {
    if (entry.exitCode !== undefined) return resolve(true);
    const timer = setTimeout(() => resolve(false), ms);
    entry.process.once('close', () => { clearTimeout(timer); resolve(true); });
    entry.process.once('error', () => { clearTimeout(timer); resolve(true); });
  });
  const data = done
    ? { proc_id: id, exit_code: entry.exitCode, stdout: entry.stdout.join(''), stderr: entry.stderr.join('') }
    : { proc_id: id, status: 'running', message: `Backgrounded after ${ms / 1000}s. shell(action='logs', proc_id='${id}') reads its output; wait and kill take the same proc_id.` };
  const failed = done && entry.exitCode !== 0;
  return { content: [{ type: 'text' as const, text: JSON.stringify({ ok: !failed, data, error: failed ? { code: 'EXIT', message: `exit ${entry.exitCode}` } : null, meta: { tool } }, null, 2) }], ...(failed ? { isError: true } : {}) };
}

function envelope(data: any, action: string) {
  return {
    content: [{ type: 'text' as const, text: JSON.stringify({ ok: true, data, error: null, meta: { tool: 'shell', action } }, null, 2) }]
  };
}

function fail(code: string, message: string) {
  return {
    content: [{ type: 'text' as const, text: JSON.stringify({ ok: false, data: null, error: { code, message }, meta: { tool: 'shell' } }, null, 2) }],
    isError: true
  };
}

export const execTool: Tool = {
  name: 'shell',
  description: 'Process execution, background jobs & package runners: exec, ps, kill, logs, wait, npx, uvx',
  inputSchema: {
    type: 'object',
    properties: {
      action: { type: 'string', enum: ['exec', 'ps', 'kill', 'logs', 'wait', 'npx', 'uvx'], description: 'Process action' },
      package: { type: 'string', description: 'Package specifier for npx / uvx' },
      args: { type: 'array', items: { type: 'string' }, description: 'Package arguments for npx / uvx' },
      command: { type: 'string', description: 'Command to execute' },
      cwd: { type: 'string', description: 'Working directory' },
      env: { type: 'object', description: 'Environment variables' },
      timeout: { type: 'number', description: 'Timeout in ms', default: 30000 },
      background: { type: 'boolean', description: 'Run in background', default: false },
      proc_id: { type: 'string', description: 'Process ID for ps/kill/logs' },
      signal: { type: 'string', description: 'Signal for kill', default: 'SIGTERM' },
      tail: { type: 'number', description: 'Lines from end for logs', default: 50 },
    },
    required: ['action']
  },
  handler: async (args) => {
    try {
      switch (args.action) {
        case 'npx':
          return npxTool.handler(args);
        case 'uvx':
          return uvxTool.handler(args);
        case 'exec': {
          if (!args.command) return fail('INVALID_PARAMS', 'command required');

          if (args.background) {
            if (args.proc_id && processes.has(args.proc_id)) return fail('CONFLICT', `Process ${args.proc_id} already exists`);
            // Run the string through the shell: splitting on spaces broke
            // quoted arguments and shell syntax for backgrounded commands.
            const { id, entry } = start([], args.command, args.cwd, args.env, args.proc_id, true);
            return envelope({ proc_id: id, pid: entry.process.pid, background: true }, 'exec');
          }

          const { stdout, stderr } = await execAsync(args.command, {
            cwd: args.cwd,
            timeout: args.timeout || 30000,
            env: { ...process.env, ...args.env, HANZO_AGENT_EXEC: '1' },
            maxBuffer: 10 * 1024 * 1024
          });

          return envelope({
            stdout: stdout || '',
            stderr: stderr || '',
            exit_code: 0,
          }, 'exec');
        }

        case 'ps': {
          const list = [];
          for (const [id, data] of processes.entries()) {
            if (args.proc_id && id !== args.proc_id) continue;
            list.push({
              proc_id: id,
              pid: data.process.pid,
              command: data.command,
              running: data.exitCode === undefined,
              exit_code: data.exitCode,
              started: data.started,
            });
          }
          return envelope({ processes: list, count: list.length }, 'ps');
        }

        case 'kill': {
          if (!args.proc_id) return fail('INVALID_PARAMS', 'proc_id required');
          const entry = processes.get(args.proc_id);
          if (!entry) return fail('NOT_FOUND', `No process: ${args.proc_id}`);

          try {
            const sig = args.signal === 'SIGKILL' ? 'SIGKILL' : 'SIGTERM';
            // Background commands run through a shell; signalling only the
            // shell orphans the actual command. start() spawns detached, so
            // on POSIX the child leads its own process group - signal the
            // group. Windows has no process groups; kill the child directly.
            if (process.platform !== 'win32') {
              try {
                process.kill(-entry.process.pid, sig);
              } catch {
                entry.process.kill(sig);
              }
            } else {
              entry.process.kill(sig);
            }
            processes.delete(args.proc_id);
            return envelope({ proc_id: args.proc_id, killed: true, signal: sig }, 'kill');
          } catch (e: any) {
            return fail('ERROR', e.message);
          }
        }

        case 'logs': {
          if (!args.proc_id) return fail('INVALID_PARAMS', 'proc_id required');
          const entry = processes.get(args.proc_id);
          if (!entry) return fail('NOT_FOUND', `No process: ${args.proc_id}`);

          const tail = args.tail || 50;
          return envelope({
            proc_id: args.proc_id,
            stdout: entry.stdout.slice(-tail).join(''),
            stderr: entry.stderr.slice(-tail).join(''),
            running: entry.exitCode === undefined,
            exit_code: entry.exitCode,
          }, 'logs');
        }

        case 'wait': {
          if (!args.proc_id) return fail('INVALID_PARAMS', 'proc_id required');
          const waitEntry = processes.get(args.proc_id);
          if (!waitEntry) return fail('NOT_FOUND', `No process: ${args.proc_id}`);

          if (waitEntry.exitCode !== undefined) {
            return envelope({
              proc_id: args.proc_id,
              exit_code: waitEntry.exitCode,
              stdout: waitEntry.stdout.join(''),
              stderr: waitEntry.stderr.join(''),
              waited: false
            }, 'wait');
          }

          const waitTimeout = args.timeout || 30000;
          return new Promise((resolve) => {
            const timer = setTimeout(() => {
              resolve(fail('TIMEOUT', `Process ${args.proc_id} did not finish within ${waitTimeout}ms`));
            }, waitTimeout);

            waitEntry.process.on('close', () => {
              clearTimeout(timer);
              resolve(envelope({
                proc_id: args.proc_id,
                exit_code: waitEntry.exitCode,
                stdout: waitEntry.stdout.join(''),
                stderr: waitEntry.stderr.join(''),
                waited: true
              }, 'wait'));
            });
          });
        }

        default:
          return fail('UNKNOWN_ACTION', `Unknown action: ${args.action}`);
      }
    } catch (error: any) {
      return fail('ERROR', `${error.message}\n${error.stdout || ''}${error.stderr || ''}`);
    }
  }
};
