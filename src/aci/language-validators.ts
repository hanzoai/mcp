/**
 * Real Per-Language Parser & Syntax Validators for Canonical MCP File Tools (HIP-1348 / #44).
 *
 * Uses actual language parsers/compilers when available on the host — never regex-only
 * mocks — and explicitly attributes the validator engine in every result:
 * - JSON:       JSON.parse ('json_parse')
 * - JavaScript: node --check ('node_v8')
 * - TypeScript: Node built-in module.stripTypeScriptTypes + V8 check ('node_ts_strip')
 * - Python:     python3 -m py_compile ('python_py_compile')
 * - Go:         gofmt -e ('gofmt_parser')
 * - Fallback:   preflightSyntaxCheck ('preflight_heuristic') when an external binary is
 *               unavailable or for unsupported languages (e.g. Rust/TSX without compiler).
 */

import { execFile } from 'child_process';
import * as fs from 'fs/promises';
import * as nodeModule from 'module';
import * as os from 'os';
import * as path from 'path';
import { performance } from 'perf_hooks';
import { preflightSyntaxCheck } from './compact-response.js';

export type ParserLanguage = 'json' | 'js' | 'ts' | 'tsx' | 'python' | 'go' | 'rust' | 'unknown';

export type ValidatorEngine =
  | 'json_parse'
  | 'node_v8'
  | 'node_ts_strip'
  | 'python_py_compile'
  | 'gofmt_parser'
  | 'preflight_heuristic';

export interface LanguageValidationDiagnostic {
  line: number;
  column: number;
  code: string;
  message: string;
  engine: ValidatorEngine;
}

export interface LanguageValidationResult {
  ok: boolean;
  language: ParserLanguage;
  engine: ValidatorEngine;
  durationMs: number;
  diagnostics: LanguageValidationDiagnostic[];
}

export interface LanguageValidationOptions {
  filePath: string;
  language?: string;
  timeoutMs?: number;
  allowHeuristicFallback?: boolean;
}

const DEFAULT_TIMEOUT_MS = 3000;

export function detectParserLanguage(filePath: string, explicit?: string): ParserLanguage {
  const norm = (explicit ?? '').trim().toLowerCase();
  if (norm === 'json') return 'json';
  if (norm === 'js' || norm === 'javascript' || norm === 'mjs' || norm === 'cjs') return 'js';
  if (norm === 'ts' || norm === 'typescript' || norm === 'mts' || norm === 'cts') return 'ts';
  if (norm === 'tsx' || norm === 'jsx') return 'tsx';
  if (norm === 'py' || norm === 'python') return 'python';
  if (norm === 'go' || norm === 'golang') return 'go';
  if (norm === 'rs' || norm === 'rust') return 'rust';

  const ext = path.extname(filePath).toLowerCase();
  switch (ext) {
    case '.json': return 'json';
    case '.js': case '.mjs': case '.cjs': return 'js';
    case '.ts': case '.mts': case '.cts': return 'ts';
    case '.tsx': case '.jsx': return 'tsx';
    case '.py': return 'python';
    case '.go': return 'go';
    case '.rs': return 'rust';
    default: return 'unknown';
  }
}

function offsetToLineColumn(content: string, offset: number): { line: number; column: number } {
  const clamped = Math.max(0, Math.min(offset, content.length));
  let line = 1;
  let lastNl = -1;
  for (let i = 0; i < clamped; i++) {
    if (content.charCodeAt(i) === 10) {
      line++;
      lastNl = i;
    }
  }
  return { line, column: clamped - lastNl };
}

function detectMergeConflicts(
  content: string,
  engine: ValidatorEngine
): LanguageValidationDiagnostic[] {
  const diags: LanguageValidationDiagnostic[] = [];
  const lines = content.replace(/\r\n/g, '\n').split('\n');
  for (let i = 0; i < lines.length; i++) {
    const ln = lines[i];
    if (/^(?:<{7}\s|={7}$|>{7}\s)/.test(ln)) {
      diags.push({
        line: i + 1,
        column: 1,
        code: 'MERGE_CONFLICT_MARKER',
        message: `Unresolved merge conflict marker "${ln.slice(0, 7)}"`,
        engine,
      });
    }
  }
  return diags;
}

const MINIMAL_ENV_KEYS = [
  'PATH',
  'HOME',
  'TMPDIR',
  'TEMP',
  'TMP',
  'LANG',
  'LC_ALL',
  'SystemRoot',
  'WINDIR',
] as const;

export function buildMinimalValidatorEnv(
  sourceEnv: NodeJS.ProcessEnv = process.env,
  extraEnv?: Record<string, string>
): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {};
  for (const key of MINIMAL_ENV_KEYS) {
    const val = sourceEnv[key];
    if (val !== undefined) {
      env[key] = val;
    }
  }
  if (extraEnv) {
    Object.assign(env, extraEnv);
  }
  return env;
}

function runExecFile(
  bin: string,
  args: string[],
  timeoutMs: number,
  extraEnv?: Record<string, string>
): Promise<{ ok: boolean; stdout: string; stderr: string; enoent: boolean }> {
  return new Promise((resolve) => {
    execFile(
      bin,
      args,
      {
        timeout: timeoutMs,
        maxBuffer: 2 * 1024 * 1024,
        env: buildMinimalValidatorEnv(process.env, extraEnv),
      },
      (err: any, stdout, stderr) => {
        if (!err) {
          return resolve({ ok: true, stdout: String(stdout ?? ''), stderr: String(stderr ?? ''), enoent: false });
        }
        resolve({
          ok: false,
          stdout: String(stdout ?? ''),
          stderr: String(stderr ?? err.message ?? ''),
          enoent: err.code === 'ENOENT',
        });
      }
    );
  });
}

async function withTempSourceFile<T>(
  ext: string,
  content: string,
  fn: (tmpFile: string, tmpDir: string) => Promise<T>
): Promise<T> {
  const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), 'hanzo-aci-lint-'));
  const safeExt = ext.startsWith('.') ? ext : `.${ext}`;
  const tmpFile = path.join(tmpDir, `candidate${safeExt}`);
  try {
    await fs.writeFile(tmpFile, content, 'utf8');
    return await fn(tmpFile, tmpDir);
  } finally {
    await fs.rm(tmpDir, { recursive: true, force: true }).catch(() => {});
  }
}

function validateJson(content: string): { engine: ValidatorEngine; diagnostics: LanguageValidationDiagnostic[] } {
  const diagnostics: LanguageValidationDiagnostic[] = [];
  try {
    JSON.parse(content);
  } catch (err: any) {
    const msg = String(err?.message ?? 'Invalid JSON');
    let line = 1;
    let column = 1;
    const lcMatch = msg.match(/line\s+(\d+)\s+column\s+(\d+)/i);
    const posMatch = msg.match(/position\s+(\d+)/i);
    if (lcMatch) {
      line = Number(lcMatch[1]);
      column = Number(lcMatch[2]);
    } else if (posMatch) {
      const lc = offsetToLineColumn(content, Number(posMatch[1]));
      line = lc.line;
      column = lc.column;
    }
    diagnostics.push({
      line,
      column,
      code: 'JSON_SYNTAX_ERROR',
      message: `Invalid JSON: ${msg}`,
      engine: 'json_parse',
    });
  }
  return { engine: 'json_parse', diagnostics };
}

function parseNodeCheckError(stderr: string): LanguageValidationDiagnostic {
  const lines = stderr.split(/\r?\n/).map((l) => l.trimEnd());
  let line = 1;
  let column = 1;
  for (const l of lines) {
    const m = /:(\d+)$/.exec(l);
    if (m) {
      line = Number(m[1]);
      break;
    }
  }
  const caretLine = lines.find((l) => /^\s*\^+$/.test(l));
  if (caretLine) {
    column = caretLine.indexOf('^') + 1;
  }
  const errLine = lines.find((l) => /SyntaxError:/i.test(l)) ?? lines.find((l) => l.length > 0) ?? 'JavaScript syntax error';
  return {
    line,
    column,
    code: 'JS_SYNTAX_ERROR',
    message: errLine.trim(),
    engine: 'node_v8',
  };
}

async function validateJavaScript(
  content: string,
  ext: string,
  timeoutMs: number
): Promise<{ engine: ValidatorEngine; diagnostics: LanguageValidationDiagnostic[] }> {
  const useExt = ext === '.mjs' || ext === '.cjs' ? ext : '.mjs';
  return withTempSourceFile(useExt, content, async (tmpFile) => {
    const res = await runExecFile(process.execPath, ['--check', tmpFile], timeoutMs);
    if (res.ok) return { engine: 'node_v8', diagnostics: [] };
    return { engine: 'node_v8', diagnostics: [parseNodeCheckError(res.stderr)] };
  });
}

async function validateTypeScript(
  content: string,
  timeoutMs: number,
  allowFallback: boolean,
  filePath: string
): Promise<{ engine: ValidatorEngine; diagnostics: LanguageValidationDiagnostic[] }> {
  const stripFn = (nodeModule as unknown as { stripTypeScriptTypes?: (code: string, opts?: { mode?: string }) => string })
    .stripTypeScriptTypes;
  if (typeof stripFn === 'function') {
    try {
      const stripped = stripFn(content, { mode: 'strip' });
      const jsCheck = await validateJavaScript(stripped, '.mjs', timeoutMs);
      if (jsCheck.diagnostics.length === 0) {
        return { engine: 'node_ts_strip', diagnostics: [] };
      }
      return {
        engine: 'node_ts_strip',
        diagnostics: jsCheck.diagnostics.map((d) => ({ ...d, code: 'TS_SYNTAX_ERROR', engine: 'node_ts_strip' })),
      };
    } catch (err: any) {
      const msg = String(err?.message ?? 'TypeScript syntax error').trim();
      const lineMatch = msg.match(/line\s+(\d+)/i);
      return {
        engine: 'node_ts_strip',
        diagnostics: [
          {
            line: lineMatch ? Number(lineMatch[1]) : 1,
            column: 1,
            code: 'TS_SYNTAX_ERROR',
            message: msg,
            engine: 'node_ts_strip',
          },
        ],
      };
    }
  }
  if (!allowFallback) {
    return {
      engine: 'node_ts_strip',
      diagnostics: [{ line: 1, column: 1, code: 'VALIDATOR_UNAVAILABLE', message: 'TypeScript parser unavailable', engine: 'node_ts_strip' }],
    };
  }
  return validateHeuristic(content, filePath, 'ts');
}

async function validatePython(
  content: string,
  timeoutMs: number,
  allowFallback: boolean,
  filePath: string
): Promise<{ engine: ValidatorEngine; diagnostics: LanguageValidationDiagnostic[] }> {
  return withTempSourceFile('.py', content, async (tmpFile) => {
    const res = await runExecFile('python3', ['-m', 'py_compile', tmpFile], timeoutMs, {
      PYTHONDONTWRITEBYTECODE: '1',
    });
    if (res.ok) return { engine: 'python_py_compile', diagnostics: [] };
    if (res.enoent && allowFallback) {
      return validateHeuristic(content, filePath, 'python');
    }
    const lineMatch = res.stderr.match(/line\s+(\d+)/i);
    const errLine =
      res.stderr
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter(Boolean)
        .reverse()
        .find((l) => /(?:SyntaxError|IndentationError|TabError):/i.test(l)) ??
      res.stderr.trim().slice(0, 240) ??
      'Python syntax error';
    return {
      engine: 'python_py_compile',
      diagnostics: [
        {
          line: lineMatch ? Number(lineMatch[1]) : 1,
          column: 1,
          code: 'PYTHON_SYNTAX_ERROR',
          message: errLine,
          engine: 'python_py_compile',
        },
      ],
    };
  });
}

async function validateGo(
  content: string,
  timeoutMs: number,
  allowFallback: boolean,
  filePath: string
): Promise<{ engine: ValidatorEngine; diagnostics: LanguageValidationDiagnostic[] }> {
  return withTempSourceFile('.go', content, async (tmpFile) => {
    const res = await runExecFile('gofmt', ['-e', tmpFile], timeoutMs);
    if (res.ok) return { engine: 'gofmt_parser', diagnostics: [] };
    if (res.enoent && allowFallback) {
      return validateHeuristic(content, filePath, 'go');
    }
    const diagnostics: LanguageValidationDiagnostic[] = [];
    for (const rawLine of res.stderr.split(/\r?\n/)) {
      const m = /:(\d+):(\d+):\s*(.+)$/.exec(rawLine.trim());
      if (m) {
        diagnostics.push({
          line: Number(m[1]),
          column: Number(m[2]),
          code: 'GO_SYNTAX_ERROR',
          message: m[3].trim(),
          engine: 'gofmt_parser',
        });
      }
    }
    if (diagnostics.length === 0) {
      diagnostics.push({
        line: 1,
        column: 1,
        code: 'GO_SYNTAX_ERROR',
        message: res.stderr.trim().slice(0, 240) || 'Go syntax error',
        engine: 'gofmt_parser',
      });
    }
    return { engine: 'gofmt_parser', diagnostics };
  });
}

function validateHeuristic(
  content: string,
  filePath: string,
  lang: 'ts' | 'js' | 'json' | 'python' | 'rust' | 'go' | 'auto'
): { engine: ValidatorEngine; diagnostics: LanguageValidationDiagnostic[] } {
  const diags = preflightSyntaxCheck(content, { filePath, language: lang });
  return {
    engine: 'preflight_heuristic',
    diagnostics: diags.map((d) => ({
      line: d.line,
      column: d.column,
      code: d.code,
      message: d.message,
      engine: 'preflight_heuristic' as const,
    })),
  };
}

/**
 * Validate source code syntax using the actual per-language parser/compiler.
 */
export async function validateLanguageSyntax(
  content: string,
  options: LanguageValidationOptions
): Promise<LanguageValidationResult> {
  const start = performance.now();
  const language = detectParserLanguage(options.filePath, options.language);
  const timeoutMs = Math.max(500, Math.floor(options.timeoutMs ?? DEFAULT_TIMEOUT_MS));
  const allowFallback = options.allowHeuristicFallback !== false;

  let out: { engine: ValidatorEngine; diagnostics: LanguageValidationDiagnostic[] };
  switch (language) {
    case 'json': out = validateJson(content); break;
    case 'js': out = await validateJavaScript(content, path.extname(options.filePath).toLowerCase(), timeoutMs); break;
    case 'ts': out = await validateTypeScript(content, timeoutMs, allowFallback, options.filePath); break;
    case 'python': out = await validatePython(content, timeoutMs, allowFallback, options.filePath); break;
    case 'go': out = await validateGo(content, timeoutMs, allowFallback, options.filePath); break;
    case 'tsx': out = validateHeuristic(content, options.filePath, 'ts'); break;
    case 'rust': out = validateHeuristic(content, options.filePath, 'rust'); break;
    default: out = validateHeuristic(content, options.filePath, 'auto'); break;
  }

  const mergeDiags = detectMergeConflicts(content, out.engine);
  const diagnostics = [...mergeDiags, ...out.diagnostics];
  const durationMs = Number((performance.now() - start).toFixed(2));
  return {
    ok: diagnostics.length === 0,
    language,
    engine: out.engine,
    durationMs,
    diagnostics,
  };
}
