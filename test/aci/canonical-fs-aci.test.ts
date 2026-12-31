/**
 * Canonical MCP fs Tool ACI Hardening & Real Per-Language Parser Tests (HIP-1348 / #44).
 *
 * Verifies:
 * 1. Real per-language parser/compiler validation (JSON, JS, TS, Python, Go) rejecting
 *    broken syntax BEFORE touching disk and attributing the real validator engine.
 * 2. Atomic permission-preserving writes (0755 executable, 0600 secret) across apply_patch & patch.
 * 3. Concurrent edit serialization and CAS conflict detection (zero silent clobbers).
 * 4. Symlink escape rejection, reject_symlinks enforcement, and dangling symlink blocking.
 * 5. Bounded read responses (max_chars) and inline post-edit context_lines windows.
 * 6. Opt-in aci_edit real parser gating (validate_with_parser: true).
 */

import { describe, test, expect, beforeEach, afterEach } from '@jest/globals';
import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { fsTool, contentHash } from '../../src/tools/unified/fs.js';
import { validateLanguageSyntax } from '../../src/aci/language-validators.js';
import { createAciTools } from '../../src/aci/tools.js';
import { runCanonicalFsBenchmark } from '../../bench/aci-canonical-fs-eval.js';

let dir: string;
let outsideDir: string;

const at = (name: string) => path.join(dir, name);
const callFs = async (args: Record<string, unknown>) => {
  const res: any = await fsTool.handler(args);
  return { ...JSON.parse(res.content[0].text), isError: !!res.isError };
};

beforeEach(() => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hanzo-fs-aci-'));
  outsideDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hanzo-fs-aci-out-'));
});

afterEach(() => {
  fs.rmSync(dir, { recursive: true, force: true });
  fs.rmSync(outsideDir, { recursive: true, force: true });
});

describe('Real per-language syntax validators (HIP-1348 / #44)', () => {
  test('JSON validator accepts valid JSON and rejects malformed JSON with line/col', async () => {
    const ok = await validateLanguageSyntax('{"a": 1}\n', { filePath: 'config.json' });
    expect(ok.ok).toBe(true);
    expect(ok.engine).toBe('json_parse');

    const bad = await validateLanguageSyntax('{\n  "a": 1,\n}\n', { filePath: 'config.json' });
    expect(bad.ok).toBe(false);
    expect(bad.engine).toBe('json_parse');
    expect(bad.diagnostics[0].code).toBe('JSON_SYNTAX_ERROR');
  });

  test('JavaScript validator uses real node --check V8 parser', async () => {
    const ok = await validateLanguageSyntax('export function add(a, b) { return a + b; }\n', { filePath: 'math.mjs' });
    expect(ok.ok).toBe(true);
    expect(ok.engine).toBe('node_v8');

    const bad = await validateLanguageSyntax('export function add(a, b) { return (a + ; }\n', { filePath: 'math.mjs' });
    expect(bad.ok).toBe(false);
    expect(bad.engine).toBe('node_v8');
    expect(bad.diagnostics[0].code).toBe('JS_SYNTAX_ERROR');
    expect(bad.diagnostics[0].line).toBe(1);
  });

  test('TypeScript validator parses real TS types and catches syntax errors', async () => {
    const ok = await validateLanguageSyntax(
      'export interface Pair { a: number; b: number }\nexport function sum(p: Pair): number { return p.a + p.b; }\n',
      { filePath: 'sum.ts' }
    );
    expect(ok.ok).toBe(true);
    expect(ok.engine).toBe('node_ts_strip');

    const bad = await validateLanguageSyntax(
      'export function sum(a: number): number { return a + ; }\n',
      { filePath: 'sum.ts' }
    );
    expect(bad.ok).toBe(false);
    expect(bad.engine).toBe('node_ts_strip');
    expect(bad.diagnostics[0].code).toBe('TS_SYNTAX_ERROR');
  });

  test('Python validator uses real python3 -m py_compile', async () => {
    const ok = await validateLanguageSyntax('def add(a: int, b: int) -> int:\n    return a + b\n', { filePath: 'calc.py' });
    expect(ok.ok).toBe(true);
    expect(ok.engine).toBe('python_py_compile');

    const bad = await validateLanguageSyntax('def add(a, b):\n    return (a + \n', { filePath: 'calc.py' });
    expect(bad.ok).toBe(false);
    expect(bad.engine).toBe('python_py_compile');
    expect(bad.diagnostics[0].code).toBe('PYTHON_SYNTAX_ERROR');
    expect(bad.diagnostics[0].line).toBe(2);
  });

  test('Go validator uses real gofmt -e parser', async () => {
    const ok = await validateLanguageSyntax('package main\n\nfunc Add(a, b int) int { return a + b }\n', { filePath: 'calc.go' });
    expect(ok.ok).toBe(true);
    expect(ok.engine).toBe('gofmt_parser');

    const bad = await validateLanguageSyntax('package main\n\nfunc Add(a, b int) int { return a + }\n', { filePath: 'calc.go' });
    expect(bad.ok).toBe(false);
    expect(bad.engine).toBe('gofmt_parser');
    expect(bad.diagnostics[0].code).toBe('GO_SYNTAX_ERROR');
    expect(bad.diagnostics[0].line).toBe(3);
  });
});

describe('Canonical fs tool ACI integration (HIP-1348 / #44)', () => {
  test('apply_patch with validate_syntax rejects broken Python/TS/Go edits without modifying disk', async () => {
    const pyFile = at('service.py');
    const orig = 'def compute(x):\n    return x * 2\n';
    fs.writeFileSync(pyFile, orig, 'utf8');
    const origHash = contentHash(orig);

    const bad = await callFs({
      action: 'apply_patch',
      uri: pyFile,
      old_text: '    return x * 2',
      new_text: '    return (x * ',
      validate_syntax: true,
    });
    expect(bad.ok).toBe(false);
    expect(bad.error.code).toBe('SYNTAX_ERROR');
    expect(bad.error.message).toContain('python_py_compile');
    // Disk must remain completely untouched
    expect(fs.readFileSync(pyFile, 'utf8')).toBe(orig);
    expect(contentHash(fs.readFileSync(pyFile, 'utf8'))).toBe(origHash);

    const good = await callFs({
      action: 'apply_patch',
      uri: pyFile,
      old_text: '    return x * 2',
      new_text: '    return x * 3',
      validate_syntax: true,
      context_lines: 2,
    });
    expect(good.ok).toBe(true);
    expect(good.data.validation.engine).toBe('python_py_compile');
    expect(good.data.context_window.text).toContain('return x * 3');
    expect(fs.readFileSync(pyFile, 'utf8')).toBe('def compute(x):\n    return x * 3\n');
  });

  test('apply_patch and patch preserve executable (0755) and owner-only (0600) permissions', async () => {
    if (process.platform === 'win32') return;
    const script = at('deploy.sh');
    fs.writeFileSync(script, '#!/bin/sh\necho v1\n', { mode: 0o755 });
    fs.chmodSync(script, 0o755);

    const secret = at('secret.env');
    fs.writeFileSync(secret, 'TOKEN=old\n', { mode: 0o600 });
    fs.chmodSync(secret, 0o600);

    const r1 = await callFs({ action: 'apply_patch', uri: script, old_text: 'echo v1', new_text: 'echo v2' });
    expect(r1.ok).toBe(true);
    expect(fs.statSync(script).mode & 0o777).toBe(0o755);

    const r2 = await callFs({
      action: 'patch',
      input: `*** Begin Patch\n*** Update File: ${secret}\n@@\n-TOKEN=old\n+TOKEN=new\n*** End Patch`,
    });
    expect(r2.ok).toBe(true);
    expect(fs.statSync(secret).mode & 0o777).toBe(0o600);
    expect(fs.readFileSync(secret, 'utf8')).toContain('TOKEN=new');
  });

  test('concurrent apply_patch calls serialize cleanly and enforce base_hash CAS without silent clobbers', async () => {
    const target = at('concurrent.ts');
    const lines = Array.from({ length: 16 }, (_, i) => `export const v${i} = ${i};`).join('\n') + '\n';
    fs.writeFileSync(target, lines, 'utf8');
    const initialHash = contentHash(lines);

    // 1. Sixteen concurrent calls sending the SAME stale base_hash: exactly 1 succeeds, 15 fail with CONFLICT.
    const casAttempts = await Promise.all(
      Array.from({ length: 16 }, (_, i) =>
        callFs({
          action: 'apply_patch',
          uri: target,
          base_hash: initialHash,
          old_text: `export const v${i} = ${i};`,
          new_text: `export const v${i} = ${i + 100};`,
        })
      )
    );
    const casOk = casAttempts.filter((r) => r.ok);
    const casConflicts = casAttempts.filter((r) => !r.ok && r.error.code === 'CONFLICT');
    expect(casOk.length).toBe(1);
    expect(casConflicts.length).toBe(15);

    // 2. Sixteen concurrent non-overlapping edits (without base_hash): path lock ensures all 16 land cleanly.
    fs.writeFileSync(target, lines, 'utf8');
    const nonOverlapping = await Promise.all(
      Array.from({ length: 16 }, (_, i) =>
        callFs({
          action: 'apply_patch',
          uri: target,
          old_text: `export const v${i} = ${i};`,
          new_text: `export const v${i} = ${i + 200};`,
        })
      )
    );
    expect(nonOverlapping.every((r) => r.ok)).toBe(true);
    const finalText = fs.readFileSync(target, 'utf8');
    for (let i = 0; i < 16; i++) {
      expect(finalText).toContain(`export const v${i} = ${i + 200};`);
    }
  });

  test('symlink escape, reject_symlinks, and dangling symlink are refused before touching target', async () => {
    const outsideFile = path.join(outsideDir, 'outside.txt');
    fs.writeFileSync(outsideFile, 'secret=1\n', 'utf8');
    const escapeLink = at('escape.txt');
    fs.symlinkSync(outsideFile, escapeLink);

    const escaped = await callFs({
      action: 'apply_patch',
      uri: escapeLink,
      old_text: 'secret=1',
      new_text: 'secret=2',
      workspace_root: dir,
    });
    expect(escaped.ok).toBe(false);
    expect(escaped.error.code).toBe('PATH_OUTSIDE_WORKSPACE');
    expect(fs.readFileSync(outsideFile, 'utf8')).toBe('secret=1\n');

    const insideFile = at('real.txt');
    fs.writeFileSync(insideFile, 'hello\n', 'utf8');
    const insideLink = at('alias.txt');
    fs.symlinkSync(insideFile, insideLink);

    const rejected = await callFs({
      action: 'apply_patch',
      uri: insideLink,
      old_text: 'hello',
      new_text: 'world',
      reject_symlinks: true,
    });
    expect(rejected.ok).toBe(false);
    expect(rejected.error.code).toBe('SYMLINK_REJECTED');
    expect(fs.readFileSync(insideFile, 'utf8')).toBe('hello\n');

    const dangling = at('dangling.txt');
    fs.symlinkSync(path.join(dir, 'missing-target.txt'), dangling);
    const danglingRead = await callFs({ action: 'read', uri: dangling, workspace_root: dir });
    expect(danglingRead.ok).toBe(false);
    expect(danglingRead.error.code).toBe('SYMLINK_REJECTED');
  });

  test('bounded fs.read enforces max_chars on clean line boundaries with exact pagination metadata', async () => {
    const bigFile = at('large.ts');
    const content = Array.from({ length: 300 }, (_, i) => `export const item_${i} = "value_${String(i).padStart(4, '0')}";`).join('\n') + '\n';
    fs.writeFileSync(bigFile, content, 'utf8');

    const bounded = await callFs({ action: 'read', uri: bigFile, offset: 0, limit: 300, max_chars: 600 });
    expect(bounded.ok).toBe(true);
    expect(bounded.data.text.length).toBeLessThanOrEqual(600);
    expect(bounded.data.truncated).toBe(true);
    expect(bounded.data.returned_lines).toBeGreaterThan(0);
    expect(bounded.data.returned_lines).toBeLessThan(300);
    expect(bounded.data.next_offset).toBe(bounded.data.returned_lines);
    expect(bounded.data.estimated_tokens).toBeGreaterThan(0);

    // Next page starts exactly where previous page stopped
    const page2 = await callFs({ action: 'read', uri: bigFile, offset: bounded.data.next_offset, limit: 10, max_chars: 600 });
    expect(page2.ok).toBe(true);
    expect(page2.data.text).toContain(`item_${bounded.data.next_offset}`);
  });

  test('opt-in aci_edit tool supports validate_with_parser real compiler gating', async () => {
    const goFile = at('handler.go');
    const orig = 'package main\n\nfunc Handle(x int) int {\n\treturn x + 1\n}\n';
    fs.writeFileSync(goFile, orig, 'utf8');

    const tools = createAciTools({ workspaceRoot: dir });
    const editTool = tools.find((t) => t.name === 'aci_edit')!;
    const bad: any = await editTool.handler({
      path: 'handler.go',
      search_block: '\treturn x + 1',
      replace_block: '\treturn x + ',
      validate_with_parser: true,
    });
    expect(bad.isError).toBe(true);
    expect(bad.content[0].text).toContain('gofmt_parser');
    expect(fs.readFileSync(goFile, 'utf8')).toBe(orig);
  });

  test('real-execution canonical fs benchmark runs live trajectories and negative controls', async () => {
    const report = await runCanonicalFsBenchmark();
    expect(report.trajectories.length).toBe(10);
    expect(report.aggregates.canonical_fs_aci.diskSyntaxCorruptions).toBe(0);
    expect(report.aggregates.canonical_fs_aci.parserRejections).toBe(5);
    expect(report.aggregates.canonical_fs_unbounded.diskSyntaxCorruptions).toBe(5);
    expect(report.deltasAciVsUnbounded.tokenReductionPct).toBeGreaterThan(80);
    expect(report.negativeControls.length).toBe(2);
    expect(report.negativeControls[1].parserRejected).toBe(false);
  });
});
