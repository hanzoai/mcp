/**
 * Atomic, Symlink-Hardened, Concurrency-Safe File Operations & Bounded Viewports
 * for Canonical MCP fs Tools (HIP-1348 / #44).
 *
 * Addresses maintainer qualification requirements:
 * 1. Atomic write-temp + fchmod + fsync + rename (preserves 0755 / 0600 modes).
 * 2. Per-canonical-path async serialization + pre-rename CAS hash check to prevent
 *    concurrent edit clobbering.
 * 3. Symlink escape and TOCTOU symlink-swap defense (lstat + workspaceRoot realpath).
 * 4. Bounded read responses (maxChars) and localized post-edit context windows.
 */

import * as crypto from 'crypto';
import * as fs from 'fs/promises';
import * as fsSync from 'fs';
import * as path from 'path';
import { estimateTokens } from './compact-response.js';

export class FsHardeningError extends Error {
  constructor(
    public readonly code: string,
    message: string
  ) {
    super(message);
    this.name = 'FsHardeningError';
  }
}

export interface SymlinkCheckOptions {
  rejectSymlinks?: boolean;
  workspaceRoot?: string;
}

export interface HardenedWriteOptions extends SymlinkCheckOptions {
  expectedHash?: string;
  preservePermissions?: boolean;
}

export interface HardenedWriteResult {
  hash: string;
  previousHash?: string;
  mode: number;
  atomic: true;
}

export interface BoundedReadOptions {
  offset?: number;
  limit?: number;
  maxChars?: number;
}

export interface BoundedReadResult {
  text: string;
  totalLines: number;
  returnedLines: number;
  omittedLines: number;
  truncated: boolean;
  nextOffset: number | null;
  estimatedTokens: number;
}

export interface EditContextWindow {
  startLine: number;
  endLine: number;
  totalLines: number;
  text: string;
}

function sha256Hash(buf: string | Buffer): string {
  return 'sha256:' + crypto.createHash('sha256').update(buf).digest('hex');
}

const pathLockChains = new Map<string, Promise<void>>();

export async function withPathLock<T>(targetPath: string, fn: () => Promise<T>): Promise<T> {
  const key = path.resolve(targetPath);
  const prev = pathLockChains.get(key) ?? Promise.resolve();
  let release!: () => void;
  const current = new Promise<void>((resolve) => {
    release = resolve;
  });
  const chained = prev.then(() => current);
  pathLockChains.set(key, chained);

  await prev;
  try {
    return await fn();
  } finally {
    release();
    if (pathLockChains.get(key) === chained) {
      pathLockChains.delete(key);
    }
  }
}

function isWithinRoot(realTarget: string, realRoot: string): boolean {
  const rel = path.relative(realRoot, realTarget);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

export async function assertSafeFileTarget(
  targetPath: string,
  options: SymlinkCheckOptions = {}
): Promise<{ lstat: fsSync.Stats | null; isSymlink: boolean }> {
  const abs = path.resolve(targetPath);
  const lstat = await fs.lstat(abs).catch((err: any) => {
    if (err?.code === 'ENOENT') return null;
    throw err;
  });
  const isSymlink = !!lstat?.isSymbolicLink();

  if (isSymlink && options.rejectSymlinks) {
    throw new FsHardeningError(
      'SYMLINK_REJECTED',
      `Refusing to operate on symbolic link: ${abs}`
    );
  }

  if (options.workspaceRoot) {
    const absRoot = path.resolve(options.workspaceRoot);
    const realRoot = await fs.realpath(absRoot).catch(() => absRoot);

    if (lstat) {
      const realTarget = await fs.realpath(abs).catch(() => {
        throw new FsHardeningError(
          'SYMLINK_REJECTED',
          `Dangling or unresolvable symbolic link: ${abs}`
        );
      });
      if (!isWithinRoot(realTarget, realRoot)) {
        throw new FsHardeningError(
          'PATH_OUTSIDE_WORKSPACE',
          `Resolved path for "${abs}" escapes workspace root "${realRoot}"`
        );
      }
    } else {
      let probe = path.dirname(abs);
      while (probe !== path.dirname(probe)) {
        const exists = await fs.lstat(probe).then(() => true, () => false);
        if (exists) break;
        probe = path.dirname(probe);
      }
      const realProbe = await fs.realpath(probe).catch(() => probe);
      if (!isWithinRoot(realProbe, realRoot)) {
        throw new FsHardeningError(
          'PATH_OUTSIDE_WORKSPACE',
          `Parent path for "${abs}" escapes workspace root "${realRoot}"`
        );
      }
    }
  }

  return { lstat, isSymlink };
}

export async function writeTextAtomicHardened(
  targetPath: string,
  content: string,
  options: HardenedWriteOptions = {}
): Promise<HardenedWriteResult> {
  const abs = path.resolve(targetPath);
  const { lstat: initialLstat } = await assertSafeFileTarget(abs, options);

  let previousHash: string | undefined;
  let existingMode = 0o666;
  let hasExisting = false;

  if (initialLstat) {
    const stat = await fs.stat(abs);
    if (!stat.isFile()) {
      throw new FsHardeningError('INVALID_PARAMS', `Not a regular file: ${abs}`);
    }
    existingMode = stat.mode & 0o777;
    hasExisting = true;
    const diskBuf = await fs.readFile(abs);
    previousHash = sha256Hash(diskBuf);
    if (options.expectedHash && previousHash !== options.expectedHash) {
      throw new FsHardeningError(
        'CONFLICT',
        `Concurrent modification detected (base_hash mismatch): expected ${options.expectedHash}, actual ${previousHash}`
      );
    }
  } else if (options.expectedHash) {
    throw new FsHardeningError('NOT_FOUND', `File not found: ${abs}`);
  }

  const dir = path.dirname(abs);
  await fs.mkdir(dir, { recursive: true });
  const nonce = crypto.randomBytes(8).toString('hex');
  const tmpFile = path.join(dir, `.${path.basename(abs)}.fs-aci-${process.pid}-${nonce}.tmp`);

  const fd = fsSync.openSync(tmpFile, 'wx', hasExisting ? 0o600 : 0o666);
  try {
    try {
      fsSync.writeFileSync(fd, content, 'utf8');
      if (hasExisting && options.preservePermissions !== false && process.platform !== 'win32') {
        fsSync.fchmodSync(fd, existingMode);
      }
      fsSync.fsyncSync(fd);
    } finally {
      fsSync.closeSync(fd);
    }

    const preRenameLstat = await fs.lstat(abs).catch(() => null);
    if (preRenameLstat?.isSymbolicLink() && options.rejectSymlinks) {
      throw new FsHardeningError(
        'SYMLINK_REJECTED',
        `Target became a symbolic link before rename: ${abs}`
      );
    }
    if (initialLstat && preRenameLstat && initialLstat.ino !== preRenameLstat.ino) {
      throw new FsHardeningError(
        'CONFLICT',
        `Target inode changed concurrently before rename: ${abs}`
      );
    }

    fsSync.renameSync(tmpFile, abs);
  } catch (err) {
    try {
      if (fsSync.existsSync(tmpFile)) fsSync.unlinkSync(tmpFile);
    } catch {
      // Ignore cleanup failure
    }
    throw err;
  }

  const finalStat = fsSync.statSync(abs);
  return {
    hash: sha256Hash(content),
    previousHash,
    mode: finalStat.mode & 0o777,
    atomic: true,
  };
}

export function formatBoundedRead(
  rawText: string,
  options: BoundedReadOptions = {}
): BoundedReadResult {
  const lines = rawText.split(/(?<=\n)/).filter((l, i, all) => l !== '' || i < all.length - 1);
  const offset = Math.max(0, Math.floor(options.offset ?? 0));
  const limit = Math.max(1, Math.floor(options.limit ?? 2000));
  const maxChars = options.maxChars !== undefined ? Math.max(64, Math.floor(options.maxChars)) : undefined;

  const slice = lines.slice(offset, offset + limit);
  const out: string[] = [];
  let usedChars = 0;
  let truncatedByBudget = false;

  for (let i = 0; i < slice.length; i++) {
    let s = slice[i].replace(/\r?\n$/, '');
    if (s.length > 2000) s = s.slice(0, 2000) + '...';
    const formatted = `${String(offset + i + 1).padStart(6)}│${s}`;
    const addedLen = formatted.length + (out.length > 0 ? 1 : 0);
    if (maxChars !== undefined && out.length > 0 && usedChars + addedLen > maxChars) {
      truncatedByBudget = true;
      break;
    }
    if (maxChars !== undefined && out.length === 0 && formatted.length > maxChars) {
      out.push(formatted.slice(0, Math.max(16, maxChars - 3)) + '...');
      usedChars = out[0].length;
      truncatedByBudget = true;
      break;
    }
    out.push(formatted);
    usedChars += addedLen;
  }

  const returnedLines = out.length;
  const endLineIdx = offset + returnedLines;
  const truncated = truncatedByBudget || endLineIdx < lines.length;
  const omittedLines = Math.max(0, lines.length - endLineIdx);
  const text = out.join('\n');

  return {
    text,
    totalLines: lines.length,
    returnedLines,
    omittedLines,
    truncated,
    nextOffset: truncated ? endLineIdx : null,
    estimatedTokens: estimateTokens(text.length),
  };
}

export function formatEditContextWindow(
  content: string,
  changedStartLine: number,
  changedEndLine: number,
  contextLines: number
): EditContextWindow {
  const lines = content.replace(/\r\n/g, '\n').split('\n');
  const totalLines = lines.length;
  const ctx = Math.max(0, Math.floor(contextLines));
  const startLine = Math.max(1, Math.min(totalLines, changedStartLine - ctx));
  const endLine = Math.max(startLine, Math.min(totalLines, changedEndLine + ctx));
  const out: string[] = [];
  for (let ln = startLine; ln <= endLine; ln++) {
    out.push(`${String(ln).padStart(6)}│${lines[ln - 1] ?? ''}`);
  }
  return {
    startLine,
    endLine,
    totalLines,
    text: out.join('\n'),
  };
}
