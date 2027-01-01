/**
 * fs against python-sdk's contract (the Rust runtime's tests assert the same):
 * `uri` (or `path`), the unified envelope, `sha256:<hex>` hashes, `write` that
 * only creates, and `apply_patch` that edits in one call, guarded by a unique
 * match and, when sent, by the hash a read returned.
 */

import { describe, test, expect, beforeEach, afterEach } from '@jest/globals';
import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { fsTool, parsePatch } from '../../../src/tools/unified/fs.js';

let d: string;
const at = (n: string) => path.join(d, n);
const call = async (args: any) => {
  const r: any = await fsTool.handler(args);
  return { ...JSON.parse(r.content[0].text), isError: !!r.isError, content: r.content };
};

beforeEach(() => { d = fs.mkdtempSync(path.join(os.tmpdir(), 'fs-test-')); });
afterEach(() => { fs.rmSync(d, { recursive: true, force: true }); });

describe('fs', () => {
  test('write creates; read numbers lines and returns the hash', async () => {
    const w = await call({ action: 'write', uri: at('sub/a.txt'), content: 'one\ntwo\nthree\n' });
    expect(w.ok).toBe(true);
    expect(w.data.hash).toMatch(/^sha256:[0-9a-f]{64}$/);

    const r = await call({ action: 'read', path: at('sub/a.txt'), offset: 1, limit: 1 });
    expect(r.data.text).toBe('     2│two');
    expect(r.data.total_lines).toBe(3);
    expect(r.data.hash).toBe(w.data.hash);
    expect(r.data.uri).toMatch(/^file:\/\//);

    const again = await call({ action: 'write', uri: at('sub/a.txt'), content: 'x' });
    expect([again.ok, again.error.code]).toEqual([false, 'CONFLICT']);
  });

  test('apply_patch needs the current hash and a unique match', async () => {
    fs.writeFileSync(at('b.txt'), 'alpha beta beta\n');
    const hash = (await call({ action: 'stat', uri: at('b.txt') })).data.hash;
    expect((await call({ action: 'apply_patch', uri: at('b.txt'), old_text: 'alpha', new_text: 'A', base_hash: 'sha256:0' })).error.code).toBe('CONFLICT');
    expect((await call({ action: 'apply_patch', uri: at('b.txt'), old_text: 'beta', new_text: 'B', base_hash: hash })).error.code).toBe('INVALID_PARAMS');
    const ok = await call({ action: 'apply_patch', uri: at('b.txt'), old_text: 'alpha', new_text: '$& A', base_hash: hash });
    expect(ok.data.previous_hash).toBe(hash);
    expect(fs.readFileSync(at('b.txt'), 'utf8')).toBe('$& A beta beta\n');
  });

  // hanzo-inc/cloud#758: one call edits a file. A model that sends uri, old_text and
  // new_text without a prior read is not refused into a read-then-retry loop; the
  // unique match is the guard, and a base_hash, when sent, is still checked.
  test('apply_patch edits in one call without a prior read', async () => {
    fs.writeFileSync(at('c.txt'), 'one\ntwo\nthree\n');
    const ok = await call({ action: 'apply_patch', uri: at('c.txt'), old_text: 'two', new_text: '2' });
    expect(ok.ok).toBe(true);
    expect(fs.readFileSync(at('c.txt'), 'utf8')).toBe('one\n2\nthree\n');
    expect(ok.data.previous_hash).toMatch(/^sha256:[0-9a-f]{64}$/);

    // Without a hash, an ambiguous or absent match is still refused, and nothing changes.
    fs.writeFileSync(at('c.txt'), 'x x\n');
    expect((await call({ action: 'apply_patch', uri: at('c.txt'), old_text: 'x', new_text: 'y' })).error.code).toBe('INVALID_PARAMS');
    expect((await call({ action: 'apply_patch', uri: at('c.txt'), old_text: 'z', new_text: 'y' })).error.code).toBe('NOT_FOUND');
    expect(fs.readFileSync(at('c.txt'), 'utf8')).toBe('x x\n');
  });

  // A patch text sent to apply_patch is pointed at the action that takes one.
  test('apply_patch names what it takes when sent a patch', async () => {
    fs.writeFileSync(at('d.txt'), 'one\n');
    const r = await call({ action: 'apply_patch', uri: at('d.txt'), input: '*** Begin Patch\n*** End Patch' });
    expect(r.error.code).toBe('INVALID_PARAMS');
    expect(r.error.message).toMatch(/old_text.*new_text/);
    expect(r.error.message).toMatch(/action "patch"/);
  });

  // The schema tells the model what apply_patch takes, so it does not guess.
  test('the schema says what apply_patch takes', () => {
    const schema = JSON.stringify({ description: fsTool.description, inputSchema: fsTool.inputSchema });
    expect(schema).toContain('apply_patch: uri, old_text (must match exactly once), new_text');
    expect(schema).toMatch(/base_hash[^"]*optional/);
  });

  test('list walks to depth, filters and pages', async () => {
    for (const f of ['a.rs', 'b.txt', 'src/c.rs', 'src/deep/d.rs']) {
      fs.mkdirSync(path.dirname(at(f)), { recursive: true });
      fs.writeFileSync(at(f), 'x');
    }
    const names = (r: any) => r.data.entries.map((e: any) => e.name);
    expect(names(await call({ action: 'list', uri: d }))).toEqual(['a.rs', 'b.txt', 'src']);
    expect(names(await call({ action: 'list', uri: d, depth: 3, pattern: '*.rs' }))).toEqual(['a.rs']);
    const page = await call({ action: 'list', uri: d, limit: 2 });
    expect(page.data.paging).toEqual({ cursor: '2', more: true, total: 3 });
    expect(names(await call({ action: 'list', uri: d, limit: 2, cursor: '2' }))).toEqual(['src']);
  });

  test('search_text finds lines under a glob, and a pattern is never a shell word', async () => {
    fs.writeFileSync(at('a.rs'), 'fn main() {}\nlet needle = 1;\n');
    fs.writeFileSync(at('b.txt'), 'needle\n');
    const s = await call({ action: 'search_text', pattern: 'needle', uri: d, glob: '*.rs' });
    expect(s.data.matches).toEqual([{ uri: 'file://' + at('a.rs'), line: 2, text: 'let needle = 1;' }]);
    const boom = at('boom');
    await call({ action: 'search_text', pattern: `"; touch ${boom}; echo "`, uri: d });
    expect(fs.existsSync(boom)).toBe(false);
  });

  test('patch applies the Rust grammar', async () => {
    fs.writeFileSync(at('u.txt'), 'keep\nold\n');
    fs.writeFileSync(at('gone.txt'), 'x');
    const cwd = process.cwd();
    process.chdir(d);
    try {
      const p = await call({ action: 'patch', input: '*** Begin Patch\n*** Add File: new.txt\n+hello\n*** Update File: u.txt\n@@\n keep\n-old\n+new\n*** Delete File: gone.txt\n*** End Patch' });
      expect(p.data.success).toBe(true);
    } finally {
      process.chdir(cwd);
    }
    expect(fs.readFileSync(at('new.txt'), 'utf8')).toBe('hello\n');
    expect(fs.readFileSync(at('u.txt'), 'utf8')).toBe('keep\nnew\n');
    expect(fs.existsSync(at('gone.txt'))).toBe(false);
    expect(parsePatch('*** Delete File: x')).toEqual([{ op: 'delete', path: 'x', hunks: [], content: '' }]);
  });

  // Same cases as rust/tests/test_fs_tools.rs: one grammar, one behaviour.
  const update = async (name: string, before: string, hunks: string) => {
    fs.writeFileSync(at(name), before);
    const r = await call({ action: 'patch', input: `*** Begin Patch\n*** Update File: ${at(name)}\n${hunks}\n*** End Patch` });
    return { result: r.data.results[0], after: fs.readFileSync(at(name), 'utf8') };
  };
  const twoFns = 'def f():\n    x = 1\ndef g():\n    x = 1\n';

  test('patch replaces after its anchor, not at the first match', async () => {
    const r = await update('r.py', twoFns, '@@ def g():\n-    x = 1\n+    x = 2');
    expect(r.result).toMatchObject({ success: true, hunks_applied: 1 });
    expect(r.after).toBe('def f():\n    x = 1\ndef g():\n    x = 2\n');
    expect((await update('r.py', twoFns, '@@ def g():\n-def g():\n+def h():')).after).toBe('def f():\n    x = 1\ndef h():\n    x = 1\n');
    expect((await update('r.py', twoFns, '@@ -1,2 +1,2 @@\n-def f():\n+def e():')).after).toBe('def e():\n    x = 1\ndef g():\n    x = 1\n');
    expect((await update('r.py', '\nold\n', '@@\n \n-old\n+new')).after).toBe('\nnew\n');
  });

  test('patch fails and writes nothing when an anchor or a context is missing', async () => {
    const anchor = await update('m.py', twoFns, '@@ def missing():\n-    x = 1\n+    x = 2');
    expect(anchor.result).toMatchObject({ success: false, error: expect.stringContaining('anchor not found') });
    expect(anchor.after).toBe(twoFns);
    const context = await update('m.py', twoFns, '@@\n-def f():\n+def e():\n@@\n-nope\n+x');
    expect(context.result).toMatchObject({ success: false, error: expect.stringContaining('Hunk 2') });
    expect(context.after).toBe(twoFns);
  });

  test('patch inserts right after its anchor', async () => {
    expect((await update('i.txt', 'a\nb\n', '@@ a\n+new')).after).toBe('a\nnew\nb\n');
    expect((await update('i.txt', 'a\nb\n', '@@\n+new')).after).toBe('a\nb\nnew\n');
  });

  test('mv, mkdir and a guarded rm', async () => {
    expect((await call({ action: 'mkdir', uri: at('x/y') })).data.created).toBe(true);
    expect((await call({ action: 'mkdir', uri: at('x/y') })).data.created).toBe(false);
    fs.writeFileSync(at('f'), '1');
    expect((await call({ action: 'mv', uri: at('f'), destination: at('x/y/g') })).data.moved).toBe(true);
    expect((await call({ action: 'rm', uri: at('x') })).error.code).toBe('INVALID_PARAMS');
    expect((await call({ action: 'rm', uri: at('x'), confirm: true })).data.removed).toBe(true);
    expect(fs.existsSync(at('x'))).toBe(false);
  });

  test('paths are absolute, actions are named, an image is pixels', async () => {
    expect((await call({ action: 'read', uri: 'relative.txt' })).error.message).toBe('Path must be absolute');
    expect((await call({ action: 'edit', uri: '/tmp/x' })).error.message).toMatch(/^Unknown action 'edit'\. Available: read, write, stat, list/);
    expect((await call({})).data.actions).toHaveLength(10);
    fs.writeFileSync(at('i.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10]));
    const r = await call({ action: 'read', uri: at('i.png') });
    expect(r.data.mime).toBe('image/png');
    expect(r.content[1]).toEqual({ type: 'image', data: 'iVBORw0KGgo=', mimeType: 'image/png' });
  });
});
