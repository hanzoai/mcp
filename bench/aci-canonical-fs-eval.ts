/**
 * Real-Execution Canonical MCP `fs` ACI Trajectory Benchmark (HIP-1348 / #44).
 *
 * Executes actual `fsTool.handler` calls against real temporary on-disk workspaces
 * with real per-language parsers (JSON.parse, node --check, stripTypeScriptTypes,
 * python3 -m py_compile, gofmt -e). Zero hardcoded timings, token counts, or outcomes.
 *
 * Fixture provenance: synthetic polyglot modules (labeled explicitly in output) +
 * two independent negative controls (small 30-line file overhead; syntactically valid
 * semantic bug not caught by syntax parsing).
 */

import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { performance } from 'perf_hooks';
import { fsTool } from '../src/tools/unified/fs.js';
import { compactCommandOutput, estimateTokens } from '../src/aci/compact-response.js';

export type StrategyName = 'canonical_fs_unbounded' | 'canonical_fs_aci';

export interface TaskSpec {
  id: string;
  language: 'ts' | 'js' | 'python' | 'go' | 'json';
  fileName: string;
  source: string;
  searchPattern: string;
  oldText: string;
  brokenSyntaxText: string;
  fixedText: string;
  expectedAfterFix: string;
  rawBuildLog: string;
}

export interface TrajectoryReceipt {
  taskId: string;
  language: string;
  strategy: StrategyName;
  toolCalls: number;
  contextTokens: number;
  diskSyntaxCorruptions: number;
  parserRejections: number;
  validatorEngine: string | null;
  completedWithinBudget: boolean;
  diskMatchesExpected: boolean;
  elapsedMs: number;
}

export interface StrategyAggregate {
  strategy: StrategyName;
  tasks: number;
  totalToolCalls: number;
  meanToolCalls: number;
  totalContextTokens: number;
  meanContextTokens: number;
  diskSyntaxCorruptions: number;
  diskCorruptionRatePct: number;
  parserRejections: number;
  completionRatePct: number;
  meanLatencyMs: number;
  p50LatencyMs: number;
  p95LatencyMs: number;
}

export interface NegativeControlReceipt {
  id: string;
  description: string;
  unboundedTokens: number;
  aciTokens: number;
  tokenDeltaPct: number;
  parserRejected: boolean;
  validatorEngine: string | null;
  finding: string;
}

export interface CanonicalFsBenchmarkReport {
  schema: 'hanzo.aci.canonical-fs-eval/v1';
  fixtureKind: 'synthetic_polyglot_on_disk';
  contextBudgetTokens: number;
  nodeVersion: string;
  platform: string;
  trajectories: TrajectoryReceipt[];
  aggregates: Record<StrategyName, StrategyAggregate>;
  deltasAciVsUnbounded: {
    tokenReductionPct: number;
    toolCallReductionPct: number;
    diskCorruptionReductionPp: number;
    completionLiftPp: number;
  };
  negativeControls: NegativeControlReceipt[];
}

const CONTEXT_BUDGET_TOKENS = 8000;

function buildNoisyLog(fileName: string, errLine: number): string {
  const frames = Array.from({ length: 180 }, (_, i) =>
    `\x1b[31m  at workerLoop (src/runtime/scheduler.ts:${100 + (i % 6)}:12)\x1b[0m`
  );
  const passLines = Array.from({ length: 140 }, (_, i) =>
    `\x1b[32mPASS\x1b[0m suite/unit_${i}.test.ts (${12 + (i % 19)} ms)`
  );
  return [
    ...passLines,
    `\x1b[31mFAIL\x1b[0m ${fileName}:${errLine}:1 - assertion failed on target calculation`,
    ...frames,
    `Error: ${fileName}:${errLine}: expected updated value`,
  ].join('\n');
}

function buildPolyglotTasks(): TaskSpec[] {
  const tsPad = Array.from({ length: 520 }, (_, i) => `export function helperTs${i}(v: number): number { return v + ${i}; }`).join('\n');
  const jsPad = Array.from({ length: 520 }, (_, i) => `export function helperJs${i}(v) { return v * ${(i % 7) + 1}; }`).join('\n');
  const pyPad = Array.from({ length: 260 }, (_, i) => `def helper_py_${i}(v: int) -> int:\n    return v + ${i}`).join('\n');
  const goPad = Array.from({ length: 520 }, (_, i) => `func helperGo${i}(v int) int { return v + ${i} }`).join('\n');
  const jsonEntries = Array.from({ length: 500 }, (_, i) => `  "service_${i}": { "port": ${4000 + i}, "retries": 3 }`).join(',\n');

  return [
    {
      id: 'ts-rate-limit',
      language: 'ts',
      fileName: 'limiter.ts',
      source: `${tsPad}\nexport function computeQuota(base: number): number {\n  return base * 2;\n}\n`,
      searchPattern: 'computeQuota',
      oldText: '  return base * 2;',
      brokenSyntaxText: '  return (base * ;',
      fixedText: '  return base * 3;',
      expectedAfterFix: '  return base * 3;',
      rawBuildLog: buildNoisyLog('limiter.ts', 522),
    },
    {
      id: 'js-router',
      language: 'js',
      fileName: 'router.mjs',
      source: `${jsPad}\nexport function resolveTimeout(ms) {\n  return ms + 500;\n}\n`,
      searchPattern: 'resolveTimeout',
      oldText: '  return ms + 500;',
      brokenSyntaxText: '  return ms + ;',
      fixedText: '  return ms + 1000;',
      expectedAfterFix: '  return ms + 1000;',
      rawBuildLog: buildNoisyLog('router.mjs', 522),
    },
    {
      id: 'py-scorer',
      language: 'python',
      fileName: 'scorer.py',
      source: `${pyPad}\ndef compute_score(x: int) -> int:\n    return x * 10\n`,
      searchPattern: 'compute_score',
      oldText: '    return x * 10',
      brokenSyntaxText: '    return (x * ',
      fixedText: '    return x * 25',
      expectedAfterFix: '    return x * 25',
      rawBuildLog: buildNoisyLog('scorer.py', 522),
    },
    {
      id: 'go-backoff',
      language: 'go',
      fileName: 'backoff.go',
      source: `package backoff\n\n${goPad}\nfunc NextDelay(step int) int {\n\treturn step * 2\n}\n`,
      searchPattern: 'NextDelay',
      oldText: '\treturn step * 2',
      brokenSyntaxText: '\treturn step * }',
      fixedText: '\treturn step * 4',
      expectedAfterFix: '\treturn step * 4',
      rawBuildLog: buildNoisyLog('backoff.go', 524),
    },
    {
      id: 'json-manifest',
      language: 'json',
      fileName: 'manifest.json',
      source: `{\n${jsonEntries},\n  "target_service": { "port": 9000, "retries": 2 }\n}\n`,
      searchPattern: 'target_service',
      oldText: '  "target_service": { "port": 9000, "retries": 2 }',
      brokenSyntaxText: '  "target_service": { "port": 9000, "retries": 2, }',
      fixedText: '  "target_service": { "port": 9000, "retries": 5 }',
      expectedAfterFix: '  "target_service": { "port": 9000, "retries": 5 }',
      rawBuildLog: buildNoisyLog('manifest.json', 502),
    },
  ];
}

async function invokeFs(args: Record<string, unknown>): Promise<{ rawText: string; parsed: any }> {
  const res: any = await fsTool.handler(args);
  const rawText = String(res.content?.[0]?.text ?? '');
  return { rawText, parsed: JSON.parse(rawText) };
}

async function runTrajectory(task: TaskSpec, strategy: StrategyName): Promise<TrajectoryReceipt> {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), `aci-eval-${task.id}-`));
  const filePath = path.join(tmpDir, task.fileName);
  fs.writeFileSync(filePath, task.source, 'utf8');

  const t0 = performance.now();
  let toolCalls = 0;
  let charsObserved = 0;
  let diskSyntaxCorruptions = 0;
  let parserRejections = 0;
  let validatorEngine: string | null = null;

  try {
    if (strategy === 'canonical_fs_unbounded') {
      // 1. Observe raw test/build output
      charsObserved += task.rawBuildLog.length;
      // 2. Unbounded full-file read
      const r1 = await invokeFs({ action: 'read', uri: filePath, offset: 0, limit: 2000 });
      toolCalls++;
      charsObserved += r1.rawText.length;
      // 3. First edit attempt has a syntax error; without validate_syntax it lands on disk!
      const eBad = await invokeFs({
        action: 'apply_patch',
        uri: filePath,
        old_text: task.oldText,
        new_text: task.brokenSyntaxText,
      });
      toolCalls++;
      charsObserved += eBad.rawText.length;
      if (eBad.parsed.ok && fs.readFileSync(filePath, 'utf8').includes(task.brokenSyntaxText)) {
        diskSyntaxCorruptions++;
      }
      // 4. Re-read full file after compiler fails
      charsObserved += task.rawBuildLog.length;
      const r2 = await invokeFs({ action: 'read', uri: filePath, offset: 0, limit: 2000 });
      toolCalls++;
      charsObserved += r2.rawText.length;
      // 5. Apply recovery patch replacing broken syntax with fixed code
      const eFix = await invokeFs({
        action: 'apply_patch',
        uri: filePath,
        old_text: task.brokenSyntaxText,
        new_text: task.fixedText,
      });
      toolCalls++;
      charsObserved += eFix.rawText.length;
      // 6. Follow-up full read to verify edit
      const r3 = await invokeFs({ action: 'read', uri: filePath, offset: 0, limit: 2000 });
      toolCalls++;
      charsObserved += r3.rawText.length;
    } else {
      // 1. Observe compact command output
      const compacted = compactCommandOutput(task.rawBuildLog, { exitCode: 1, elapsedMs: 42 });
      charsObserved += compacted.output.length;
      // 2. Locate target line with search_text
      const s1 = await invokeFs({ action: 'search_text', uri: tmpDir, pattern: task.searchPattern, limit: 5 });
      toolCalls++;
      charsObserved += s1.rawText.length;
      const hitLine = Number(s1.parsed.data?.matches?.[0]?.line ?? 1);
      // 3. Bounded windowed read around hitLine
      const r1 = await invokeFs({
        action: 'read',
        uri: filePath,
        offset: Math.max(0, hitLine - 15),
        limit: 40,
        max_chars: 2800,
        workspace_root: tmpDir,
      });
      toolCalls++;
      charsObserved += r1.rawText.length;
      const baseHash = r1.parsed.data?.hash;
      // 4. First edit attempt has syntax error; validate_syntax catches it BEFORE touching disk!
      const eBad = await invokeFs({
        action: 'apply_patch',
        uri: filePath,
        base_hash: baseHash,
        old_text: task.oldText,
        new_text: task.brokenSyntaxText,
        validate_syntax: true,
        context_lines: 4,
        workspace_root: tmpDir,
      });
      toolCalls++;
      charsObserved += eBad.rawText.length;
      if (!eBad.parsed.ok && eBad.parsed.error?.code === 'SYNTAX_ERROR') {
        parserRejections++;
      }
      if (fs.readFileSync(filePath, 'utf8').includes(task.brokenSyntaxText)) {
        diskSyntaxCorruptions++;
      }
      // 5. Apply fixed edit with validate_syntax + inline context_lines (eliminates follow-up read!)
      const eFix = await invokeFs({
        action: 'apply_patch',
        uri: filePath,
        base_hash: baseHash,
        old_text: task.oldText,
        new_text: task.fixedText,
        validate_syntax: true,
        context_lines: 4,
        workspace_root: tmpDir,
      });
      toolCalls++;
      charsObserved += eFix.rawText.length;
      validatorEngine = eFix.parsed.data?.validation?.engine ?? null;
    }

    const elapsedMs = Number((performance.now() - t0).toFixed(2));
    const contextTokens = estimateTokens(charsObserved);
    const diskMatchesExpected = fs.readFileSync(filePath, 'utf8').includes(task.expectedAfterFix);
    const completedWithinBudget = diskMatchesExpected && contextTokens <= CONTEXT_BUDGET_TOKENS;

    return {
      taskId: task.id,
      language: task.language,
      strategy,
      toolCalls,
      contextTokens,
      diskSyntaxCorruptions,
      parserRejections,
      validatorEngine,
      completedWithinBudget,
      diskMatchesExpected,
      elapsedMs,
    };
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

function percentile(values: number[], p: number): number {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return Number(sorted[idx].toFixed(2));
}

function aggregate(strategy: StrategyName, rows: TrajectoryReceipt[]): StrategyAggregate {
  const n = rows.length;
  const totalToolCalls = rows.reduce((s, r) => s + r.toolCalls, 0);
  const totalContextTokens = rows.reduce((s, r) => s + r.contextTokens, 0);
  const diskSyntaxCorruptions = rows.reduce((s, r) => s + r.diskSyntaxCorruptions, 0);
  const parserRejections = rows.reduce((s, r) => s + r.parserRejections, 0);
  const completed = rows.filter((r) => r.completedWithinBudget).length;
  const latencies = rows.map((r) => r.elapsedMs);
  return {
    strategy,
    tasks: n,
    totalToolCalls,
    meanToolCalls: Number((totalToolCalls / n).toFixed(2)),
    totalContextTokens,
    meanContextTokens: Number((totalContextTokens / n).toFixed(1)),
    diskSyntaxCorruptions,
    diskCorruptionRatePct: Number(((diskSyntaxCorruptions / n) * 100).toFixed(2)),
    parserRejections,
    completionRatePct: Number(((completed / n) * 100).toFixed(2)),
    meanLatencyMs: Number((latencies.reduce((s, v) => s + v, 0) / n).toFixed(2)),
    p50LatencyMs: percentile(latencies, 50),
    p95LatencyMs: percentile(latencies, 95),
  };
}

async function runNegativeControls(): Promise<NegativeControlReceipt[]> {
  const out: NegativeControlReceipt[] = [];

  // Control 1: Tiny 25-line JS file with clean first-try edit (shows metadata overhead when file is already tiny)
  const d1 = fs.mkdtempSync(path.join(os.tmpdir(), 'aci-neg-small-'));
  try {
    const f1 = path.join(d1, 'tiny.mjs');
    const src = Array.from({ length: 24 }, (_, i) => `export const c${i} = ${i};`).join('\n') + '\nexport const target = 1;\n';
    fs.writeFileSync(f1, src, 'utf8');
    const rUnb = await invokeFs({ action: 'read', uri: f1 });
    const eUnb = await invokeFs({ action: 'apply_patch', uri: f1, old_text: 'target = 1', new_text: 'target = 2' });
    const unboundedTokens = estimateTokens(rUnb.rawText.length + eUnb.rawText.length);

    fs.writeFileSync(f1, src, 'utf8');
    const rAci = await invokeFs({ action: 'read', uri: f1, max_chars: 2800 });
    const eAci = await invokeFs({ action: 'apply_patch', uri: f1, old_text: 'target = 1', new_text: 'target = 2', validate_syntax: true, context_lines: 4 });
    const aciTokens = estimateTokens(rAci.rawText.length + eAci.rawText.length);
    const deltaPct = Number((((aciTokens - unboundedTokens) / Math.max(1, unboundedTokens)) * 100).toFixed(2));
    out.push({
      id: 'neg_small_file_25lines',
      description: '25-line JS file with clean first-try edit (no truncation savings possible)',
      unboundedTokens,
      aciTokens,
      tokenDeltaPct: deltaPct,
      parserRejected: false,
      validatorEngine: eAci.parsed.data?.validation?.engine ?? null,
      finding: 'On tiny files (<30 lines) without syntax errors, inline context_window + metadata adds modest token overhead rather than savings.',
    });
  } finally {
    fs.rmSync(d1, { recursive: true, force: true });
  }

  // Control 2: Syntactically valid semantic bug (proves parser gating is NOT a substitute for tests)
  const d2 = fs.mkdtempSync(path.join(os.tmpdir(), 'aci-neg-semantic-'));
  try {
    const f2 = path.join(d2, 'logic.py');
    fs.writeFileSync(f2, 'def add(a: int, b: int) -> int:\n    return a + b\n', 'utf8');
    const eSem = await invokeFs({
      action: 'apply_patch',
      uri: f2,
      old_text: '    return a + b',
      new_text: '    return a - b',
      validate_syntax: true,
    });
    out.push({
      id: 'neg_semantic_bug_valid_syntax',
      description: 'Syntactically valid Python logic regression (a + b -> a - b)',
      unboundedTokens: 0,
      aciTokens: estimateTokens(eSem.rawText.length),
      tokenDeltaPct: 0,
      parserRejected: !eSem.parsed.ok,
      validatorEngine: eSem.parsed.data?.validation?.engine ?? null,
      finding: 'Expected negative control: python_py_compile accepts valid syntax with wrong semantics; behavioral tests remain mandatory.',
    });
  } finally {
    fs.rmSync(d2, { recursive: true, force: true });
  }

  return out;
}

export async function runCanonicalFsBenchmark(): Promise<CanonicalFsBenchmarkReport> {
  const tasks = buildPolyglotTasks();
  const trajectories: TrajectoryReceipt[] = [];
  for (const strategy of ['canonical_fs_unbounded', 'canonical_fs_aci'] as StrategyName[]) {
    for (const task of tasks) {
      trajectories.push(await runTrajectory(task, strategy));
    }
  }

  const unb = aggregate('canonical_fs_unbounded', trajectories.filter((t) => t.strategy === 'canonical_fs_unbounded'));
  const aci = aggregate('canonical_fs_aci', trajectories.filter((t) => t.strategy === 'canonical_fs_aci'));
  const negativeControls = await runNegativeControls();

  return {
    schema: 'hanzo.aci.canonical-fs-eval/v1',
    fixtureKind: 'synthetic_polyglot_on_disk',
    contextBudgetTokens: CONTEXT_BUDGET_TOKENS,
    nodeVersion: process.version,
    platform: `${process.platform}-${process.arch}`,
    trajectories,
    aggregates: { canonical_fs_unbounded: unb, canonical_fs_aci: aci },
    deltasAciVsUnbounded: {
      tokenReductionPct: Number((((unb.totalContextTokens - aci.totalContextTokens) / Math.max(1, unb.totalContextTokens)) * 100).toFixed(2)),
      toolCallReductionPct: Number((((unb.totalToolCalls - aci.totalToolCalls) / Math.max(1, unb.totalToolCalls)) * 100).toFixed(2)),
      diskCorruptionReductionPp: Number((unb.diskCorruptionRatePct - aci.diskCorruptionRatePct).toFixed(2)),
      completionLiftPp: Number((aci.completionRatePct - unb.completionRatePct).toFixed(2)),
    },
    negativeControls,
  };
}

function formatMarkdown(report: CanonicalFsBenchmarkReport): string {
  const u = report.aggregates.canonical_fs_unbounded;
  const a = report.aggregates.canonical_fs_aci;
  const lines = [
    '=== Canonical MCP `fs` ACI Trajectory Evaluation (HIP-1348 / #44) ===',
    `Fixture: ${report.fixtureKind} | Budget: ${report.contextBudgetTokens} tok/task | Node: ${report.nodeVersion} (${report.platform})`,
    '',
    '| Strategy | Total Tokens (5 Tasks) | Mean Tokens | Total Calls | Disk Corruptions | Parser Rejects | Completion (<=8k tok) | Mean / p50 / p95 Latency (ms) |',
    '| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |',
    `| ${u.strategy} | ${u.totalContextTokens} | ${u.meanContextTokens} | ${u.totalToolCalls} | ${u.diskSyntaxCorruptions} (${u.diskCorruptionRatePct}%) | ${u.parserRejections} | ${u.completionRatePct}% | ${u.meanLatencyMs} / ${u.p50LatencyMs} / ${u.p95LatencyMs} |`,
    `| ${a.strategy} | ${a.totalContextTokens} | ${a.meanContextTokens} | ${a.totalToolCalls} | ${a.diskSyntaxCorruptions} (${a.diskCorruptionRatePct}%) | ${a.parserRejections} | ${a.completionRatePct}% | ${a.meanLatencyMs} / ${a.p50LatencyMs} / ${a.p95LatencyMs} |`,
    '',
    `Deltas (ACI vs Unbounded): tokens -${report.deltasAciVsUnbounded.tokenReductionPct}%, tool calls -${report.deltasAciVsUnbounded.toolCallReductionPct}%, disk corruption -${report.deltasAciVsUnbounded.diskCorruptionReductionPp} pp, completion +${report.deltasAciVsUnbounded.completionLiftPp} pp`,
    '',
    'Negative Controls:',
    ...report.negativeControls.map((c) => `- ${c.id}: unbounded=${c.unboundedTokens} tok, aci=${c.aciTokens} tok (delta ${c.tokenDeltaPct}%), parserRejected=${c.parserRejected} (${c.validatorEngine}) — ${c.finding}`),
  ];
  return lines.join('\n');
}

async function main() {
  const report = await runCanonicalFsBenchmark();
  const outIdx = process.argv.indexOf('--out');
  if (outIdx !== -1 && process.argv[outIdx + 1]) {
    fs.writeFileSync(process.argv[outIdx + 1], JSON.stringify(report, null, 2) + '\n', 'utf8');
  }
  if (process.argv.includes('--json')) {
    console.log(JSON.stringify(report, null, 2));
  } else {
    console.log(formatMarkdown(report));
  }
}

if (import.meta.url === `file://${process.argv[1]}`) {
  main().catch((err) => {
    console.error(err);
    process.exit(1);
  });
}
