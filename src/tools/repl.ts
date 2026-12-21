/**
 * repl — Persistent stateful workspace REPL tool (HIP-0300 / CLI ≡ MCP parity).
 *
 * Canonical multi-language REPL (`lang: "py" | "ts" | "js" | "rs" | "go" | "cpp" | "sh"`,
 * default `"py"`, explicitly rejecting `"p"` and unknown identifiers):
 * - `py`: persistent Python 3 worker with NDJSON sentinel framing, warm globals,
 *   stdout/stderr capture, last-expression `repr`, and structured tracebacks.
 * - `js` / `ts`: persistent in-process `vm.createContext` session (with Node built-in
 *   `stripTypeScriptTypes` for `ts`) keeping bindings warm across turns.
 * - `sh`: persistent `/bin/sh` subshell with randomized per-call sentinel framing.
 * - `rs` / `go` / `cpp`: cached incremental scratch runners under a per-process temp directory.
 */

import { spawn, ChildProcessWithoutNullStreams } from 'node:child_process';
import * as crypto from 'node:crypto';
import * as fs from 'node:fs';
import * as moduleMod from 'node:module';
import * as os from 'node:os';
import * as path from 'node:path';
import * as util from 'node:util';
import * as vm from 'node:vm';
import { Tool, ToolResult } from '../types/index.js';

export const REPL_LANGS = ['py', 'ts', 'js', 'rs', 'go', 'cpp', 'sh'] as const;
export type ReplLang = (typeof REPL_LANGS)[number];

const VALID_LANG_SET = new Set<string>(REPL_LANGS);
const FRAME_PREFIX = '__HANZO_REPL_FRAME_7f3a__:';
const DEFAULT_TIMEOUT_SECS = 30;
const MAX_TIMEOUT_SECS = 300;
const MAX_OUTPUT_BYTES = 64 * 1024;
const ALLOWED_ARG_KEYS = new Set(['code', 'lang', 'reset', 'timeout_secs', 'cwd']);

let callSeq = 1;

const PY_DRIVER = `
import ast, io, json, sys, traceback, contextlib

PREFIX = "${FRAME_PREFIX}"
G = {"__name__": "__main__"}
sys.path.insert(0, ".")

def run_cell(code):
    out = io.StringIO()
    err = io.StringIO()
    exit_code = 0
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            tree = ast.parse(code, mode="exec")
            if tree.body and isinstance(tree.body[-1], ast.Expr):
                last = ast.Expression(tree.body.pop().value)
                if tree.body:
                    exec(compile(tree, "<repl>", "exec"), G, G)
                val = eval(compile(last, "<repl>", "eval"), G, G)
                if val is not None:
                    print(repr(val))
            else:
                exec(compile(tree, "<repl>", "exec"), G, G)
        except SystemExit as e:
            exit_code = int(e.code) if isinstance(e.code, int) else (0 if e.code is None else 1)
        except BaseException:
            exit_code = 1
            traceback.print_exc(file=err)
    return {"exit_code": exit_code, "stdout": out.getvalue(), "stderr": err.getvalue()}

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    res = run_cell(req.get("code", ""))
    sys.__stdout__.write(PREFIX + json.dumps(res) + "\\n")
    sys.__stdout__.flush()
`;

function isSecretEnvKey(key: string): boolean {
  const u = key.toUpperCase();
  return (
    u.endsWith('_API_KEY') ||
    u.endsWith('_TOKEN') ||
    u.endsWith('_SECRET') ||
    u.endsWith('_PASSWORD') ||
    u.startsWith('AWS_') ||
    u === 'HANZO_API_KEY' ||
    u === 'HANZO_USER_KEY' ||
    u === 'OPENAI_API_KEY' ||
    u === 'ANTHROPIC_API_KEY' ||
    u === 'GITHUB_TOKEN' ||
    u === 'GH_TOKEN'
  );
}

function cleanEnv(): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (v !== undefined && !isSecretEnvKey(k)) {
      env[k] = v;
    }
  }
  return env;
}

function clampOutput(s: string): string {
  if (Buffer.byteLength(s, 'utf8') <= MAX_OUTPUT_BYTES) return s;
  const buf = Buffer.from(s, 'utf8').subarray(0, MAX_OUTPUT_BYTES);
  return `${buf.toString('utf8')}\n... [output truncated]`;
}

export function parseReplLang(raw: unknown): { ok: true; lang: ReplLang } | { ok: false; error: string } {
  if (raw === undefined || raw === null) {
    return { ok: true, lang: 'py' };
  }
  if (typeof raw !== 'string') {
    return { ok: false, error: `invalid repl lang '${String(raw)}' (expected one of: ${REPL_LANGS.join(', ')})` };
  }
  const trimmed = raw.trim();
  if (VALID_LANG_SET.has(trimmed)) {
    return { ok: true, lang: trimmed as ReplLang };
  }
  return {
    ok: false,
    error: `invalid repl lang '${trimmed}' (expected one of: ${REPL_LANGS.join(', ')})`,
  };
}

interface ExecOutcome {
  exit_code: number;
  stdout: string;
  stderr: string;
  timed_out: boolean;
}

interface SubprocessWorker {
  proc: ChildProcessWithoutNullStreams;
  cwd: string;
  buffer: string;
}

interface JsSession {
  ctx: vm.Context;
  sandbox: Record<string, any>;
}

const subWorkers = new Map<'py' | 'sh', SubprocessWorker>();
const jsSessions = new Map<'js' | 'ts', JsSession>();
const scratchRoot = path.join(os.tmpdir(), `hanzo-mcp-ts-repl-${process.pid}`);

function killWorker(lang: 'py' | 'sh'): void {
  const existing = subWorkers.get(lang);
  if (existing) {
    subWorkers.delete(lang);
    try {
      existing.proc.kill('SIGKILL');
    } catch {}
  }
}

export function resetReplSession(lang: ReplLang): void {
  if (lang === 'py' || lang === 'sh') {
    killWorker(lang);
  } else if (lang === 'js' || lang === 'ts') {
    jsSessions.delete(lang);
  } else {
    try {
      fs.rmSync(path.join(scratchRoot, lang), { recursive: true, force: true });
    } catch {}
  }
}

export function resetAllReplSessions(): void {
  killWorker('py');
  killWorker('sh');
  jsSessions.clear();
  try {
    fs.rmSync(scratchRoot, { recursive: true, force: true });
  } catch {}
}

process.once('exit', () => {
  resetAllReplSessions();
});

function ensureSubWorker(lang: 'py' | 'sh', cwd: string): SubprocessWorker {
  const existing = subWorkers.get(lang);
  if (existing && existing.cwd === cwd && existing.proc.exitCode === null && !existing.proc.killed) {
    return existing;
  }
  killWorker(lang);

  const proc =
    lang === 'py'
      ? spawn('python3', ['-u', '-c', PY_DRIVER], { cwd, env: cleanEnv(), stdio: ['pipe', 'pipe', 'pipe'] })
      : spawn('/bin/sh', ['-s'], { cwd, env: cleanEnv(), stdio: ['pipe', 'pipe', 'pipe'] });
  proc.unref();

  const worker: SubprocessWorker = { proc, cwd, buffer: '' };
  subWorkers.set(lang, worker);
  return worker;
}

function runPyCell(code: string, cwd: string, timeoutMs: number): Promise<ExecOutcome> {
  return new Promise((resolve, reject) => {
    const worker = ensureSubWorker('py', cwd);
    let settled = false;

    const cleanup = () => {
      clearTimeout(timer);
      worker.proc.stdout.off('data', onData);
      worker.proc.off('exit', onExit);
      worker.proc.off('error', onError);
    };

    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      cleanup();
      killWorker('py');
      resolve({
        exit_code: 124,
        stdout: '',
        stderr: `repl timed out after ${Math.ceil(timeoutMs / 1000)}s`,
        timed_out: true,
      });
    }, timeoutMs);

    const onError = (err: Error) => {
      if (settled) return;
      settled = true;
      cleanup();
      killWorker('py');
      reject(err);
    };

    const onExit = () => {
      if (settled) return;
      settled = true;
      cleanup();
      killWorker('py');
      reject(new Error('py repl worker exited unexpectedly'));
    };

    const onData = (chunk: Buffer) => {
      worker.buffer += chunk.toString('utf8');
      let nl = worker.buffer.indexOf('\n');
      while (nl !== -1) {
        const line = worker.buffer.slice(0, nl).replace(/\r$/, '');
        worker.buffer = worker.buffer.slice(nl + 1);
        if (line.startsWith(FRAME_PREFIX)) {
          settled = true;
          cleanup();
          try {
            const parsed = JSON.parse(line.slice(FRAME_PREFIX.length));
            resolve({
              exit_code: Number(parsed.exit_code ?? 0),
              stdout: clampOutput(String(parsed.stdout ?? '')),
              stderr: clampOutput(String(parsed.stderr ?? '')),
              timed_out: false,
            });
          } catch (e) {
            reject(e);
          }
          return;
        }
        nl = worker.buffer.indexOf('\n');
      }
    };

    worker.proc.stdout.on('data', onData);
    worker.proc.once('exit', onExit);
    worker.proc.once('error', onError);
    worker.proc.stdin.write(`${JSON.stringify({ code })}\n`);
  });
}

function runShCell(code: string, cwd: string, timeoutMs: number): Promise<ExecOutcome> {
  return new Promise((resolve, reject) => {
    const worker = ensureSubWorker('sh', cwd);
    const sentinel = `__HANZO_SH_END_${process.pid}_${callSeq++}__`;
    let out = '';
    let settled = false;

    const cleanup = () => {
      clearTimeout(timer);
      worker.proc.stdout.off('data', onData);
      worker.proc.off('exit', onExit);
      worker.proc.off('error', onError);
    };

    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      cleanup();
      killWorker('sh');
      resolve({
        exit_code: 124,
        stdout: '',
        stderr: `repl timed out after ${Math.ceil(timeoutMs / 1000)}s`,
        timed_out: true,
      });
    }, timeoutMs);

    const onError = (err: Error) => {
      if (settled) return;
      settled = true;
      cleanup();
      killWorker('sh');
      reject(err);
    };

    const onExit = () => {
      if (settled) return;
      settled = true;
      cleanup();
      killWorker('sh');
      reject(new Error('sh repl worker exited unexpectedly'));
    };

    const onData = (chunk: Buffer) => {
      worker.buffer += chunk.toString('utf8');
      let nl = worker.buffer.indexOf('\n');
      while (nl !== -1) {
        const line = worker.buffer.slice(0, nl).replace(/\r$/, '');
        worker.buffer = worker.buffer.slice(nl + 1);
        if (line.startsWith(`${sentinel}:`)) {
          const rc = Number.parseInt(line.slice(sentinel.length + 1).trim(), 10);
          settled = true;
          cleanup();
          // Strip the single framing newline emitted before the sentinel.
          const cleanOut = out.endsWith('\n') ? out.slice(0, -1) : out;
          resolve({
            exit_code: Number.isFinite(rc) ? rc : 1,
            stdout: clampOutput(cleanOut),
            stderr: '',
            timed_out: false,
          });
          return;
        }
        out += `${line}\n`;
        nl = worker.buffer.indexOf('\n');
      }
    };

    worker.proc.stdout.on('data', onData);
    worker.proc.once('exit', onExit);
    worker.proc.once('error', onError);
    worker.proc.stdin.write(`${code}\n__hz_rc=$?\nprintf '\\n${sentinel}:%d\\n' "$__hz_rc"\n`);
  });
}

function runJsOrTsCell(lang: 'js' | 'ts', code: string, timeoutMs: number): ExecOutcome {
  let session = jsSessions.get(lang);
  if (!session) {
    const sandbox: Record<string, any> = {
      console: {},
      Buffer,
      URL,
      URLSearchParams,
      setTimeout,
      clearTimeout,
    };
    sandbox.globalThis = sandbox;
    session = { ctx: vm.createContext(sandbox), sandbox };
    jsSessions.set(lang, session);
  }

  let stdout = '';
  let stderr = '';
  let exit_code = 0;
  let timed_out = false;

  session.sandbox.console = {
    log: (...a: unknown[]) => { stdout += `${util.format(...a)}\n`; },
    info: (...a: unknown[]) => { stdout += `${util.format(...a)}\n`; },
    warn: (...a: unknown[]) => { stderr += `${util.format(...a)}\n`; },
    error: (...a: unknown[]) => { stderr += `${util.format(...a)}\n`; },
  };

  try {
    let source = code;
    if (lang === 'ts') {
      const strip = (moduleMod as unknown as { stripTypeScriptTypes?: (s: string, opts?: Record<string, string>) => string }).stripTypeScriptTypes;
      if (typeof strip === 'function') {
        source = strip(code, { mode: 'strip' });
      }
    }
    const val = vm.runInContext(source, session.ctx, {
      filename: lang === 'ts' ? '<repl.ts>' : '<repl.js>',
      timeout: timeoutMs,
    });
    if (val !== undefined && stdout === '') {
      stdout += `${util.inspect(val)}\n`;
    }
  } catch (e: any) {
    if (e?.code === 'ERR_SCRIPT_EXECUTION_TIMEOUT') {
      exit_code = 124;
      timed_out = true;
      stderr += `repl timed out after ${Math.ceil(timeoutMs / 1000)}s\n`;
    } else {
      exit_code = 1;
      stderr += `${e?.stack || String(e)}\n`;
    }
  }

  return {
    exit_code,
    stdout: clampOutput(stdout),
    stderr: clampOutput(stderr),
    timed_out,
  };
}

function runOneshot(program: string, args: string[], cwd: string, timeoutMs: number): Promise<ExecOutcome> {
  return new Promise((resolve, reject) => {
    const child = spawn(program, args, { cwd, env: cleanEnv(), stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    let err = '';
    let settled = false;

    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      try {
        child.kill('SIGKILL');
      } catch {}
      resolve({
        exit_code: 124,
        stdout: '',
        stderr: `repl timed out after ${Math.ceil(timeoutMs / 1000)}s`,
        timed_out: true,
      });
    }, timeoutMs);

    child.stdout.on('data', (d: Buffer) => { out += d.toString('utf8'); });
    child.stderr.on('data', (d: Buffer) => { err += d.toString('utf8'); });
    child.once('error', (e) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      reject(e);
    });
    child.once('close', (code) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({
        exit_code: code ?? 1,
        stdout: clampOutput(out),
        stderr: clampOutput(err),
        timed_out: false,
      });
    });
  });
}

async function runCompiledCell(lang: 'rs' | 'go' | 'cpp', code: string, cwd: string, timeoutMs: number): Promise<ExecOutcome> {
  const dir = path.join(scratchRoot, lang);
  fs.mkdirSync(dir, { recursive: true });
  const short = crypto.createHash('sha256').update(`${lang}:${code}`).digest('hex').slice(0, 16);

  if (lang === 'rs') {
    const src = path.join(dir, `cell_${short}.rs`);
    const bin = path.join(dir, `cell_${short}`);
    if (!fs.existsSync(bin)) {
      const wrapped = code.includes('fn main') ? code : `fn main() {\n${code}\n}\n`;
      fs.writeFileSync(src, wrapped, 'utf8');
      const compiled = await runOneshot('rustc', ['--edition=2021', src, '-o', bin], cwd, timeoutMs);
      if (compiled.timed_out || compiled.exit_code !== 0) return compiled;
    }
    return runOneshot(bin, [], cwd, timeoutMs);
  }

  if (lang === 'go') {
    const cellDir = path.join(dir, `go_${short}`);
    fs.mkdirSync(cellDir, { recursive: true });
    const src = path.join(cellDir, 'main.go');
    const wrapped = code.includes('package ') ? code : `package main\nfunc main() {\n${code}\n}\n`;
    fs.writeFileSync(src, wrapped, 'utf8');
    return runOneshot('go', ['run', src], cwd, timeoutMs);
  }

  const src = path.join(dir, `cell_${short}.cpp`);
  const bin = path.join(dir, `cell_${short}`);
  if (!fs.existsSync(bin)) {
    const wrapped = code.includes('int main')
      ? code
      : `#include <iostream>\nint main() {\n${code}\nreturn 0;\n}\n`;
    fs.writeFileSync(src, wrapped, 'utf8');
    const compiled = await runOneshot('c++', ['-std=c++20', src, '-o', bin], cwd, timeoutMs);
    if (compiled.timed_out || compiled.exit_code !== 0) return compiled;
  }
  return runOneshot(bin, [], cwd, timeoutMs);
}

function envelope(data: unknown, action: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: true, data, error: null, meta: { tool: 'repl', action } }, null, 2) }],
  };
}

function fail(action: string, code: string, message: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: false, data: null, error: { code, message }, meta: { tool: 'repl', action } }, null, 2) }],
    isError: true,
  };
}

export const replTool: Tool = {
  name: 'repl',
  description:
    'Run stateful code in a persistent workspace REPL (py default; ts, js, rs, go, cpp, sh). Rejects "p" and unknown languages.',
  inputSchema: {
    type: 'object',
    properties: {
      code: {
        type: 'string',
        description: 'Source code to execute in the workspace REPL.',
      },
      lang: {
        type: 'string',
        enum: [...REPL_LANGS],
        default: 'py',
        description: 'REPL language (default: "py"; "p" is explicitly rejected).',
      },
      reset: {
        type: 'boolean',
        default: false,
        description: 'Reset persistent session state for this language before executing.',
      },
      timeout_secs: {
        type: 'integer',
        minimum: 1,
        description: 'Per-call timeout in seconds (default: 30, max: 300).',
      },
      cwd: {
        type: 'string',
        description: 'Optional working directory for execution.',
      },
    },
    required: ['code'],
    additionalProperties: false,
  },
  handler: async (args: any = {}): Promise<ToolResult> => {
    if (!args || typeof args !== 'object' || Array.isArray(args)) {
      return fail('parse', 'INVALID_ARGS', 'repl expects a JSON object payload');
    }
    const unknownKeys = Object.keys(args).filter((k) => !ALLOWED_ARG_KEYS.has(k));
    if (unknownKeys.length > 0) {
      return fail('parse', 'INVALID_ARGS', `unknown repl parameter(s): ${unknownKeys.join(', ')}`);
    }
    if (typeof args.code !== 'string') {
      return fail('parse', 'INVALID_ARGS', 'code (string) is required');
    }

    const parsedLang = parseReplLang(args.lang);
    if (!parsedLang.ok) {
      return fail(String(args.lang ?? 'py'), 'INVALID_ARGS', parsedLang.error);
    }
    const lang = parsedLang.lang;

    let timeoutSecs = DEFAULT_TIMEOUT_SECS;
    if (args.timeout_secs !== undefined) {
      if (typeof args.timeout_secs !== 'number' || !Number.isInteger(args.timeout_secs) || args.timeout_secs < 1) {
        return fail(lang, 'INVALID_ARGS', 'timeout_secs must be an integer >= 1');
      }
      timeoutSecs = Math.min(args.timeout_secs, MAX_TIMEOUT_SECS);
    }

    const cwd = typeof args.cwd === 'string' && args.cwd.trim() ? args.cwd.trim() : process.cwd();
    if (!fs.existsSync(cwd) || !fs.statSync(cwd).isDirectory()) {
      return fail(lang, 'INVALID_ARGS', `cwd does not exist or is not a directory: ${cwd}`);
    }

    const reset = args.reset === true;
    if (reset) {
      resetReplSession(lang);
    }

    const started = Date.now();
    const timeoutMs = timeoutSecs * 1000;
    try {
      let outcome: ExecOutcome;
      if (lang === 'py') {
        outcome = await runPyCell(args.code, cwd, timeoutMs);
      } else if (lang === 'sh') {
        outcome = await runShCell(args.code, cwd, timeoutMs);
      } else if (lang === 'js' || lang === 'ts') {
        outcome = runJsOrTsCell(lang, args.code, timeoutMs);
      } else {
        outcome = await runCompiledCell(lang, args.code, cwd, timeoutMs);
      }

      return envelope(
        {
          lang,
          exit_code: outcome.exit_code,
          timed_out: outcome.timed_out,
          duration_ms: Date.now() - started,
          stdout: outcome.stdout,
          stderr: outcome.stderr,
          reset,
        },
        lang,
      );
    } catch (e: any) {
      return fail(lang, 'REPL_ERROR', e?.message || String(e));
    }
  },
};

export const replTools: Tool[] = [replTool];
