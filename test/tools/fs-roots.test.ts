import { afterEach, beforeEach, describe, expect, test } from '@jest/globals';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { getConfiguredTools } from '../../src/tools/index.js';

describe('project directories for the filesystem tool', () => {
  let tmp: string;
  let root: string;
  let neighbor: string;
  beforeEach(() => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'project-files-'));
    root = path.join(tmp, 'project');
    neighbor = path.join(tmp, 'project copy');
    fs.mkdirSync(root);
    fs.mkdirSync(neighbor);
    fs.writeFileSync(path.join(neighbor, 'other.txt'), 'temporary test');
  });
  afterEach(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const files = (allowedPaths: string[]) => getConfiguredTools({ allowedPaths }).find(t => t.name === 'fs')!;

  test('each server applies its own approved roots to reads and moves', async () => {
    const first = files([root]);
    const second = files([neighbor]);
    const uri = path.join(neighbor, 'other.txt');
    expect((await second.handler({ action: 'read', path: uri })).isError).toBeFalsy();
    const refusal = await first.handler({ action: 'read', uri: 'file://' + uri });
    expect(refusal.isError).toBe(true);
    expect(JSON.stringify(refusal)).toContain('OUTSIDE_PROJECT');
    expect(JSON.stringify(refusal)).not.toContain('temporary test');
    const destination = path.join(root, 'renamed.txt');
    expect((await second.handler({ action: 'mv', uri, destination })).isError).toBe(true);
    expect(fs.existsSync(destination)).toBe(false);
    expect(fs.existsSync(uri)).toBe(true);
    expect((await files([neighbor, root]).handler({ action: 'mv', uri, destination })).isError).toBeFalsy();
    expect(fs.existsSync(destination)).toBe(true);
  });

  test('authorize every patch path before creating any file', async () => {
    const one = path.join(root, 'notes', 'a.txt');
    const two = path.join(neighbor, 'notes', 'b.txt');
    const input = ['*** Begin Patch', '*** Add File: ' + one, '+one',
      '*** Add File: ' + two, '+two', '*** End Patch', ''].join('\n');
    const result = await files([root]).handler({ action: 'patch', input });
    expect(JSON.stringify(result)).toContain('OUTSIDE_PROJECT');
    expect(fs.existsSync(one)).toBe(false);
    expect(fs.existsSync(two)).toBe(false);
  });

  test('a linked directory outside the project is never walked', async () => {
    const link = path.join(root, 'link');
    fs.symlinkSync(neighbor, link, process.platform === 'win32' ? 'junction' : 'dir');
    const tool = files([root]);
    const result = await tool.handler({ action: 'list', uri: root, depth: 3 });
    expect(result.isError).toBeFalsy();
    expect(JSON.stringify(result)).not.toContain('other.txt');
    const output = path.join(link, 'notes', 'new.txt');
    const denial = await tool.handler({ action: 'write', uri: output, content: 'test' });
    expect(denial.isError).toBe(true);
    expect(fs.existsSync(output)).toBe(false);
  });
});
