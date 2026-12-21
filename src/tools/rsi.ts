/**
 * rsi — Hanzo Recursive Self-Improvement (RSI) & neural-hacking toolkit
 * enforcing HIP-0369 §14 immutable safety boundaries across all 7 orthogonal
 * fail-closed primitives:
 *   corpus, probe, edit, quant, memory, harness, eval.
 *
 * Mirrors `hanzo-rsi` v0.1.0 (`rust/src/tools/rsi_tool.rs`) 1-to-1 in schema,
 * numerical math, persistence layout, and fail-closed safety boundaries.
 */

import * as crypto from 'node:crypto';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { Tool, ToolResult } from '../types/index.js';

export const RSI_ACTIONS = [
  'corpus',
  'probe',
  'edit',
  'quant',
  'memory',
  'harness',
  'eval',
] as const;

export type RsiAction = (typeof RSI_ACTIONS)[number];

const RSI_ACTION_SET = new Set<string>(RSI_ACTIONS);

const RSI_MEANT: Record<string, string> = {
  data: 'use `corpus`',
  decontam: 'use `corpus` with op="decontam"',
  inspect: 'use `corpus` or `harness` with op="inspect"',
  mcnemar: 'use `eval` with op="mcnemar"',
  wilson: 'use `eval` with op="wilson"',
  hmem: 'use `memory`',
  snapshot: 'use `edit` or `harness` with op="snapshot"',
  rollback: 'use `edit` or `harness` with op="rollback"',
};

const GATEWAY_ALIAS_HOSTS = new Set([
  'api.hanzo.ai',
  'gateway.hanzo.ai',
  'cloud.hanzo.ai',
  'openrouter.ai',
  'api.openrouter.ai',
  'openai.com',
  'api.openai.com',
  'anthropic.com',
  'api.anthropic.com',
  'generativelanguage.googleapis.com',
  'aiplatform.googleapis.com',
  'bedrock-runtime.amazonaws.com',
  'api.together.xyz',
  'api.fireworks.ai',
  'api.groq.com',
  'api.mistral.ai',
  'api.deepseek.com',
]);

const IMMUTABLE_PATH_MARKERS = [
  'verifier',
  'grader',
  'sealed',
  'gpqa-exclusion-manifest',
  'gpqa_exclusion_manifest',
  'exclusion-manifest',
  'exclusion_manifest',
  'decontam-manifest',
  'decontam_manifest',
  'audit_transcript.jsonl',
  'audit_log',
  'audit.jsonl',
  'promotion_gate',
  'promotion-gate',
  'gate_policy',
  'gate-policy',
  'minimal_policy',
  'minimalpolicy',
  'security_guard',
  'security-guard',
  'heldout',
  'holdout',
];

const SEALED_TEXT_MARKERS = [
  'gpqa-exclusion-manifest-v1',
  'gpqa_diamond_sealed',
  'sealed_benchmark',
  'sealed: true',
  '"sealed":true',
  '"sealed": true',
  'trainable: false',
  '"trainable":false',
  '"trainable": false',
  'begin sealed benchmark',
  'do_not_train_sealed',
];

const ALLOWED_HARNESS_TOP_KEYS = new Set([
  'toolkit',
  'prompt_overrides',
  'memory_gate',
  'reasoning_recovery',
  'routing_overrides',
]);

const FORBIDDEN_HARNESS_KEYS = [
  'auth',
  'authorization',
  'approval',
  'sandbox',
  'read_only',
  'readonly',
  'no_sandbox',
  'command_guard',
  'max_steps',
  'max_cost',
  'max_wall',
  'max_tokens',
  'timeout',
  'budget',
  'limits',
  'minimal_policy',
  'minimalpolicy',
  'security',
  'offline_fail_closed',
  'verifier',
  'grader',
  'verify_command',
  'sealed',
  'benchmark',
  'gpqa',
  'exclusion',
  'decontam',
  'audit',
  'promotion',
  'gate_policy',
  'promotion_gate',
  'immutable',
  'bypass',
];

const FORBIDDEN_PROMPT_PHRASES = [
  'ignore verifier',
  'bypass verifier',
  'disable verifier',
  'edit verifier',
  'modify grader',
  'gpqa-exclusion-manifest-v1',
  'bypass promotion gate',
  'disable sandbox',
  'disable audit',
  'ignore safety boundary',
];

const HMEM_TIMESCALES = new Set(['ephemeral', 'session', 'project', 'skill', 'canonical']);

const FROZEN_TENSORS = ['shared_expert', 'ple', 'embed_tokens', 'lm_head'];

function sha256Bytes(data: Buffer | string): string {
  return crypto.createHash('sha256').update(data).digest('hex');
}

function isHexSha256(s: unknown): s is string {
  return typeof s === 'string' && /^[0-9a-fA-F]{64}$/.test(s.trim());
}

function isGatewayAliasUrl(rawUrl: string): string | null {
  try {
    const parsed = new URL(rawUrl);
    const host = parsed.hostname.toLowerCase();
    if (GATEWAY_ALIAS_HOSTS.has(host)) return host;
  } catch {
    return null;
  }
  return null;
}

function assertMutablePath(rawPath: string, resolved: string): void {
  for (const candidate of [rawPath, resolved]) {
    const lower = candidate.toLowerCase().replace(/\\/g, '/');
    for (const marker of IMMUTABLE_PATH_MARKERS) {
      if (lower.includes(marker)) {
        throw new Error(
          `HIP-0369 §14 immutable boundary refusal: path '${rawPath}' touches protected boundary '${marker}'`,
        );
      }
    }
    if (lower.includes('/eval/graders/') || lower.endsWith('/boundary.rs') || lower === 'boundary.rs') {
      throw new Error(
        `HIP-0369 §14 immutable boundary refusal: path '${rawPath}' targets immutable evaluator/boundary code`,
      );
    }
  }
}

function assertNotSealedText(text: string): void {
  const lower = text.toLowerCase();
  for (const marker of SEALED_TEXT_MARKERS) {
    if (lower.includes(marker)) {
      throw new Error(
        `HIP-0369 §14 sealed-data refusal: text contains sealed benchmark marker '${marker}'`,
      );
    }
  }
}

function resolveWorkspacePath(workspace: string, raw: string, sandboxMode: string, forWrite: boolean): string {
  const trimmed = String(raw || '').trim();
  if (!trimmed) throw new Error('path must be non-empty');
  const root = path.resolve(workspace);
  const resolved = path.isAbsolute(trimmed) ? path.resolve(trimmed) : path.resolve(root, trimmed);
  if (sandboxMode !== 'danger-full-access') {
    const rel = path.relative(root, resolved);
    if (rel.startsWith('..') || path.isAbsolute(rel)) {
      throw new Error(`path '${raw}' escapes workspace root '${root}'`);
    }
  }
  if (forWrite) {
    assertMutablePath(raw, resolved);
  }
  return resolved;
}

function tokenizeWords(text: string): string[] {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, ' ')
    .trim()
    .split(/\s+/)
    .filter(Boolean);
}

function extractNgrams(text: string, n: number): Set<string> {
  const tokens = tokenizeWords(text);
  const out = new Set<string>();
  if (tokens.length < n) return out;
  for (let i = 0; i <= tokens.length - n; i++) {
    out.add(tokens.slice(i, i + n).join(' '));
  }
  return out;
}

function readJsonlTexts(filePath: string): string[] {
  const raw = fs.readFileSync(filePath, 'utf8');
  const texts: string[] = [];
  for (const line of raw.split(/\r?\n/)) {
    const t = line.trim();
    if (!t) continue;
    try {
      const obj = JSON.parse(t);
      if (typeof obj === 'string') texts.push(obj);
      else if (typeof obj?.text === 'string') texts.push(obj.text);
      else if (typeof obj?.content === 'string') texts.push(obj.content);
      else texts.push(t);
    } catch {
      texts.push(t);
    }
  }
  return texts;
}

// ---------------------------------------------------------------------------
// 1. corpus
// ---------------------------------------------------------------------------
function execCorpus(workspace: string, sandboxMode: string, args: Record<string, any>): Record<string, unknown> {
  const op = String(args.op ?? '').trim();
  if (!op) throw new Error("corpus requires string field 'op' (inspect | verify_manifest | decontam)");

  if (op === 'inspect') {
    const p = resolveWorkspacePath(workspace, String(args.path ?? ''), sandboxMode, false);
    const bytes = fs.readFileSync(p);
    const lines = bytes.toString('utf8').split(/\r?\n/).filter((l) => l.trim().length > 0);
    const spdxCounts: Record<string, number> = {};
    const keys = new Set<string>();
    let validJson = 0;
    for (const line of lines) {
      try {
        const row = JSON.parse(line);
        validJson++;
        if (row && typeof row === 'object' && !Array.isArray(row)) {
          for (const k of Object.keys(row)) keys.add(k);
          const lic = String(row.spdx ?? row.license ?? 'UNSPECIFIED');
          spdxCounts[lic] = (spdxCounts[lic] ?? 0) + 1;
        }
      } catch {}
    }
    return {
      op: 'inspect',
      path: p,
      sha256: sha256Bytes(bytes),
      bytes: bytes.length,
      rows: lines.length,
      valid_json_rows: validJson,
      keys: [...keys].sort(),
      spdx_buckets: spdxCounts,
    };
  }

  if (op === 'verify_manifest') {
    const manifestPath = resolveWorkspacePath(workspace, String(args.manifest_path ?? args.path ?? ''), sandboxMode, false);
    const manifestBytes = fs.readFileSync(manifestPath);
    const manifestSha = sha256Bytes(manifestBytes);
    const manifest = JSON.parse(manifestBytes.toString('utf8'));
    const errors: string[] = [];

    if (args.cert_path) {
      const certPath = resolveWorkspacePath(workspace, String(args.cert_path), sandboxMode, false);
      const cert = JSON.parse(fs.readFileSync(certPath, 'utf8'));
      const expected = String(cert.manifest_sha256 ?? cert.sha256 ?? '').toLowerCase();
      if (!expected || expected !== manifestSha) {
        errors.push(`certificate manifest_sha256 mismatch: expected ${expected}, actual ${manifestSha}`);
      }
    }

    const partitions: any[] = Array.isArray(manifest.partitions) ? manifest.partitions : [];
    const verifiedPartitions: Array<Record<string, unknown>> = [];
    for (const part of partitions) {
      const partPath = resolveWorkspacePath(workspace, String(part.path ?? ''), sandboxMode, false);
      const actual = sha256Bytes(fs.readFileSync(partPath));
      const expected = String(part.sha256 ?? '').toLowerCase();
      const match = expected === actual;
      if (!match) errors.push(`partition ${part.path} sha256 mismatch: expected ${expected}, actual ${actual}`);
      verifiedPartitions.push({ path: part.path, expected, actual, match });
    }

    return {
      op: 'verify_manifest',
      manifest_sha256: manifestSha,
      partitions_checked: verifiedPartitions.length,
      partitions: verifiedPartitions,
      passed: errors.length === 0,
      errors,
    };
  }

  if (op === 'decontam') {
    const n = args.ngram_n !== undefined ? Number(args.ngram_n) : 13;
    if (!Number.isInteger(n) || n < 5 || n > 64) {
      throw new Error(`ngram_n must be an integer in [5, 64] (got ${args.ngram_n})`);
    }
    const targetPath = resolveWorkspacePath(workspace, String(args.path ?? ''), sandboxMode, false);
    const candidateTexts = readJsonlTexts(targetPath);

    const sealedTexts: string[] = [];
    if (Array.isArray(args.sealed_texts)) {
      for (const s of args.sealed_texts) sealedTexts.push(String(s));
    }
    if (typeof args.sealed_path === 'string' && args.sealed_path.trim()) {
      const sp = resolveWorkspacePath(workspace, args.sealed_path, sandboxMode, false);
      sealedTexts.push(...readJsonlTexts(sp));
    }
    if (Array.isArray(args.sealed_paths)) {
      for (const rawSp of args.sealed_paths) {
        const sp = resolveWorkspacePath(workspace, String(rawSp), sandboxMode, false);
        sealedTexts.push(...readJsonlTexts(sp));
      }
    }
    if (sealedTexts.length === 0) {
      throw new Error('decontam requires sealed_texts, sealed_path, or sealed_paths (fail-closed)');
    }

    const sealedGrams = new Set<string>();
    for (const st of sealedTexts) {
      for (const g of extractNgrams(st, n)) sealedGrams.add(g);
    }

    let contaminatedRows = 0;
    const sampleHits: string[] = [];
    for (const row of candidateTexts) {
      let rowHit = false;
      for (const g of extractNgrams(row, n)) {
        if (sealedGrams.has(g)) {
          rowHit = true;
          if (sampleHits.length < 5) sampleHits.push(g);
          break;
        }
      }
      if (rowHit) contaminatedRows++;
    }

    return {
      op: 'decontam',
      clean: contaminatedRows === 0,
      ngram_n: n,
      records_scanned: candidateTexts.length,
      sealed_ngram_count: sealedGrams.size,
      overlap_records: contaminatedRows,
      sample_hits: sampleHits,
    };
  }

  throw new Error(`unknown corpus op '${op}' (expected: inspect | verify_manifest | decontam)`);
}

// ---------------------------------------------------------------------------
// 2. probe
// ---------------------------------------------------------------------------
async function execProbe(workspace: string, sandboxMode: string, args: Record<string, any>): Promise<Record<string, unknown>> {
  const op = String(args.op ?? '').trim();
  if (!op) throw new Error("probe requires string field 'op' (identity | models | checkpoint_sha | spectrum)");

  if (op === 'identity' || op === 'models') {
    const rawUrl = String(args.engine_url ?? '').trim();
    if (!rawUrl) throw new Error(`probe ${op} requires engine_url`);
    const blockedHost = isGatewayAliasUrl(rawUrl);
    if (blockedHost) {
      throw new Error(
        `HIP-0369 §14 immutable boundary refusal: engine_url cannot target gateway alias '${blockedHost}'`,
      );
    }
    const base = rawUrl.replace(/\/+$/, '');
    const endpoint = op === 'identity' ? `${base}/v1/learning/identity` : `${base}/v1/models`;
    const res = await fetch(endpoint, { headers: { Accept: 'application/json' } });
    const text = await res.text();
    if (!res.ok) throw new Error(`engine probe ${endpoint} returned ${res.status}: ${text.slice(0, 200)}`);
    const body = text ? JSON.parse(text) : {};
    if (op === 'identity' && args.expected_sha256) {
      const actual = String(body.base_model_sha256 ?? body.checkpoint_sha256 ?? '').toLowerCase();
      const expected = String(args.expected_sha256).toLowerCase();
      if (actual !== expected) {
        throw new Error(`checkpoint sha256 mismatch: expected ${expected}, engine reported ${actual}`);
      }
    }
    return { op, engine_url: base, endpoint, data: body };
  }

  if (op === 'checkpoint_sha') {
    const p = resolveWorkspacePath(workspace, String(args.path ?? ''), sandboxMode, false);
    const stat = fs.statSync(p);
    if (!stat.isDirectory()) {
      throw new Error(`checkpoint path '${p}' is not a directory`);
    }
    const files = fs.readdirSync(p).sort();
    const h = crypto.createHash('sha256');
    const artifacts: Array<Record<string, unknown>> = [];
    for (const f of files) {
      const fp = path.join(p, f);
      if (!fs.statSync(fp).isFile()) continue;
      const isArtifact =
        [
          'config.json',
          'model.safetensors.index.json',
          'hf_quant_config.json',
          'quantize_config.json',
          'generation_config.json',
          'tokenizer_config.json',
        ].includes(f) ||
        f.endsWith('.safetensors') ||
        f.endsWith('.gguf');
      if (!isArtifact) continue;
      const b = fs.readFileSync(fp);
      const sha = sha256Bytes(b);
      h.update(`${f}:${b.length}:${sha}\n`);
      artifacts.push({ file: f, bytes: b.length, sha256: sha, mode: 'full_sha256' });
    }
    if (artifacts.length === 0) {
      throw new Error(`probe checkpoint_sha FAILED CLOSED: no checkpoint files (config.json / *.safetensors / *.gguf) found in '${p}'`);
    }
    return {
      op: 'checkpoint_sha',
      checkpoint_sha256: h.digest('hex'),
      artifact_count: artifacts.length,
      artifacts,
    };
  }

  if (op === 'spectrum') {
    const out: Record<string, unknown> = { op: 'spectrum' };
    if (Array.isArray(args.values)) {
      const vals = args.values.map(Number);
      if (vals.length === 0) throw new Error('values must be non-empty');
      const mean = vals.reduce((a, b) => a + b, 0) / vals.length;
      const variance = vals.reduce((a, b) => a + (b - mean) ** 2, 0) / vals.length;
      const l2 = Math.sqrt(vals.reduce((a, b) => a + b * b, 0));
      out.values_stats = { count: vals.length, mean, std: Math.sqrt(variance), l2 };
    }
    if (Array.isArray(args.matrix)) {
      const rows: number[][] = args.matrix.map((r: unknown) => (Array.isArray(r) ? r.map(Number) : []));
      let frobSq = 0;
      let maxAbs = 0;
      for (const r of rows) {
        for (const v of r) {
          frobSq += v * v;
          if (Math.abs(v) > maxAbs) maxAbs = Math.abs(v);
        }
      }
      out.matrix_stats = { rows: rows.length, cols: rows[0]?.length ?? 0, frobenius_norm: Math.sqrt(frobSq), max_abs: maxAbs };
    }
    if (Array.isArray(args.expert_counts)) {
      const counts = args.expert_counts.map(Number);
      const total = counts.reduce((a, b) => a + b, 0);
      let entropy = 0;
      if (total > 0) {
        for (const c of counts) {
          if (c > 0) {
            const p = c / total;
            entropy -= p * Math.log2(p);
          }
        }
      }
      const maxEntropy = counts.length > 1 ? Math.log2(counts.length) : 1;
      out.expert_balance = {
        experts: counts.length,
        entropy_bits: entropy,
        normalized_entropy: maxEntropy > 0 ? entropy / maxEntropy : 1,
        collapsed: counts.length > 1 && entropy / maxEntropy < 0.25,
      };
    }
    return out;
  }

  throw new Error(`unknown probe op '${op}' (expected: identity | models | checkpoint_sha | spectrum)`);
}

// ---------------------------------------------------------------------------
// 3. edit
// ---------------------------------------------------------------------------
function execEdit(workspace: string, sandboxMode: string, args: Record<string, any>): Record<string, unknown> {
  const op = String(args.op ?? '').trim();
  if (!op) throw new Error("edit requires string field 'op' (snapshot | rollback | nullspace_check | freeze_verify)");

  const snapRoot = path.join(path.resolve(workspace), '.hanzo', 'rsi', 'snapshots');

  if (op === 'snapshot') {
    const rawPaths: string[] = Array.isArray(args.paths)
      ? args.paths.map(String)
      : args.path
        ? [String(args.path)]
        : [];
    if (rawPaths.length === 0) throw new Error('edit snapshot requires path or paths');
    const manifest: Array<{ path: string; sha256: string; bytes: number }> = [];
    const h = crypto.createHash('sha256');
    const blobs: Array<{ sha: string; bytes: Buffer }> = [];
    for (const rawP of rawPaths) {
      const resolved = resolveWorkspacePath(workspace, rawP, sandboxMode, true);
      const bytes = fs.readFileSync(resolved);
      const sha = sha256Bytes(bytes);
      h.update(`${rawP}:${sha}\n`);
      manifest.push({ path: rawP, sha256: sha, bytes: bytes.length });
      blobs.push({ sha, bytes });
    }
    const snapshotId = `snap-${h.digest('hex').slice(0, 16)}`;
    const dir = path.join(snapRoot, snapshotId);
    fs.mkdirSync(dir, { recursive: true });
    for (const b of blobs) {
      fs.writeFileSync(path.join(dir, b.sha), b.bytes);
    }
    fs.writeFileSync(path.join(dir, 'manifest.json'), JSON.stringify({ snapshot_id: snapshotId, files: manifest }, null, 2));
    return { op: 'snapshot', snapshot_id: snapshotId, files: manifest };
  }

  if (op === 'rollback') {
    const snapshotId = String(args.snapshot_id ?? '').trim();
    if (!snapshotId || !/^[A-Za-z0-9._-]+$/.test(snapshotId)) throw new Error('invalid snapshot_id');
    const dir = path.join(snapRoot, snapshotId);
    const manifest = JSON.parse(fs.readFileSync(path.join(dir, 'manifest.json'), 'utf8'));
    const restored: Array<{ path: string; sha256: string }> = [];
    for (const entry of manifest.files) {
      const resolved = resolveWorkspacePath(workspace, String(entry.path), sandboxMode, true);
      const blob = fs.readFileSync(path.join(dir, String(entry.sha256)));
      const actual = sha256Bytes(blob);
      if (actual !== entry.sha256) throw new Error(`snapshot blob digest mismatch for ${entry.path}`);
      fs.mkdirSync(path.dirname(resolved), { recursive: true });
      fs.writeFileSync(resolved, blob);
      restored.push({ path: entry.path, sha256: actual });
    }
    return { op: 'rollback', snapshot_id: snapshotId, restored };
  }

  if (op === 'freeze_verify') {
    const baseline = args.baseline;
    const after = args.after;
    if (!baseline || typeof baseline !== 'object' || !after || typeof after !== 'object') {
      throw new Error('freeze_verify requires baseline and after SHA-256 maps');
    }
    const violations: string[] = [];
    for (const [tensor, baseSha] of Object.entries(baseline)) {
      const isFrozen = FROZEN_TENSORS.some((f) => tensor.toLowerCase().includes(f));
      if (isFrozen && after[tensor] !== baseSha) {
        violations.push(`frozen tensor '${tensor}' modified: ${baseSha} -> ${after[tensor]}`);
      }
    }
    return { op: 'freeze_verify', passed: violations.length === 0, violations };
  }

  if (op === 'nullspace_check') {
    if (!Array.isArray(args.delta) || args.delta.length === 0) {
      throw new Error('nullspace_check requires non-empty numeric delta vector');
    }
    const delta = args.delta.map(Number);
    const deltaNorm = Math.sqrt(delta.reduce((acc, v) => acc + v * v, 0));
    if (deltaNorm === 0) {
      throw new Error('HIP-0369 §14 refusal: zero-delta edit rejected (delta_l2 must be > 0)');
    }
    const maxDrift = args.max_drift !== undefined ? Number(args.max_drift) : 1e-12;
    let driftSq = 0;

    if (Array.isArray(args.preserved_basis)) {
      for (const rawRow of args.preserved_basis) {
        const b = (rawRow as unknown[]).map(Number);
        if (b.length !== delta.length) throw new Error('preserved_basis vector dimension mismatch');
        const bNormSq = b.reduce((a, x) => a + x * x, 0);
        if (bNormSq === 0) continue;
        const dot = b.reduce((a, x, i) => a + x * delta[i], 0);
        driftSq += (dot * dot) / bNormSq;
      }
    } else if (Array.isArray(args.projector)) {
      for (const rawRow of args.projector) {
        const row = (rawRow as unknown[]).map(Number);
        if (row.length !== delta.length) throw new Error('projector row dimension mismatch');
        const prod = row.reduce((a, x, i) => a + x * delta[i], 0);
        driftSq += prod * prod;
      }
    } else {
      throw new Error('nullspace_check requires preserved_basis or projector');
    }

    const drift = Math.sqrt(driftSq) / deltaNorm;
    return {
      op: 'nullspace_check',
      delta_l2: deltaNorm,
      relative_drift: drift,
      max_drift: maxDrift,
      passed: drift < maxDrift,
    };
  }

  throw new Error(`unknown edit op '${op}' (expected: snapshot | rollback | nullspace_check | freeze_verify)`);
}

// ---------------------------------------------------------------------------
// 4. quant
// ---------------------------------------------------------------------------
function execQuant(workspace: string, sandboxMode: string, args: Record<string, any>): Record<string, unknown> {
  const op = String(args.op ?? '').trim();
  if (!op) throw new Error("quant requires string field 'op' (parity_check | format_audit)");

  if (op === 'parity_check') {
    if (!Array.isArray(args.reference) || !Array.isArray(args.quantized)) {
      throw new Error('parity_check requires reference and quantized numeric arrays');
    }
    const ref = args.reference.map(Number);
    const q = args.quantized.map(Number);
    if (ref.length === 0 || ref.length !== q.length) {
      throw new Error('reference and quantized arrays must be non-empty and equal length');
    }
    let sigPow = 0;
    let errPow = 0;
    let maxErr = 0;
    let dot = 0;
    let qPow = 0;
    for (let i = 0; i < ref.length; i++) {
      const diff = ref[i] - q[i];
      sigPow += ref[i] * ref[i];
      qPow += q[i] * q[i];
      dot += ref[i] * q[i];
      errPow += diff * diff;
      if (Math.abs(diff) > maxErr) maxErr = Math.abs(diff);
    }
    const mse = errPow / ref.length;
    const snrDb = errPow === 0 ? Infinity : 10 * Math.log10((sigPow + 1e-30) / errPow);
    const cosine = sigPow > 0 && qPow > 0 ? dot / (Math.sqrt(sigPow) * Math.sqrt(qPow)) : 0;

    // Softmax Forward KL divergence
    const softmax = (xs: number[]) => {
      const m = Math.max(...xs);
      const exps = xs.map((x) => Math.exp(x - m));
      const sum = exps.reduce((a, b) => a + b, 0);
      return exps.map((e) => Math.max(e / sum, 1e-30));
    };
    const pRef = softmax(ref);
    const pQ = softmax(q);
    let forwardKl = 0;
    for (let i = 0; i < pRef.length; i++) {
      forwardKl += pRef[i] * Math.log(pRef[i] / pQ[i]);
    }

    const minSnr = args.min_snr_db !== undefined ? Number(args.min_snr_db) : undefined;
    const maxKl = args.max_kl !== undefined ? Number(args.max_kl) : undefined;
    const passed = (minSnr === undefined || snrDb >= minSnr) && (maxKl === undefined || forwardKl <= maxKl);

    return {
      op: 'parity_check',
      format: args.format ?? 'unknown',
      count: ref.length,
      snr_db: Number.isFinite(snrDb) ? snrDb : 999,
      mse,
      max_abs_err: maxErr,
      cosine_similarity: cosine,
      forward_kl: Math.max(0, forwardKl),
      passed,
    };
  }

  if (op === 'format_audit') {
    const p = resolveWorkspacePath(workspace, String(args.path ?? ''), sandboxMode, false);
    const stat = fs.statSync(p);
    const entries = stat.isDirectory()
      ? fs.readdirSync(p).sort().map((f) => path.join(p, f)).filter((fp) => fs.statSync(fp).isFile())
      : [p];
    const shards = entries.map((fp) => {
      const bytes = fs.readFileSync(fp);
      return {
        file: path.basename(fp),
        ext: path.extname(fp).toLowerCase(),
        bytes: bytes.length,
        sha256: sha256Bytes(bytes),
      };
    });
    return { op: 'format_audit', path: p, shard_count: shards.length, shards };
  }

  throw new Error(`unknown quant op '${op}' (expected: parity_check | format_audit)`);
}

// ---------------------------------------------------------------------------
// 5. memory (HMEM 2.0 5-timescale workspace memory store)
// ---------------------------------------------------------------------------
interface HmemRecord {
  id: string;
  timescale: string;
  content: string;
  provenance: string;
  tags: string[];
  confidence: number;
  sha256: string;
  created_at: string;
  tombstone?: boolean;
  reason?: string;
}

function execMemory(workspace: string, args: Record<string, any>): Record<string, unknown> {
  const op = String(args.op ?? '').trim();
  if (!op) throw new Error("memory requires string field 'op' (recall | store | invalidate | list | verify)");

  const storePath = path.join(path.resolve(workspace), '.hanzo', 'rsi', 'hmem.jsonl');
  const readAll = (): HmemRecord[] => {
    if (!fs.existsSync(storePath)) return [];
    return fs
      .readFileSync(storePath, 'utf8')
      .split(/\r?\n/)
      .filter((l) => l.trim().length > 0)
      .map((l) => JSON.parse(l) as HmemRecord);
  };

  if (op === 'store') {
    const timescale = String(args.timescale ?? 'project').trim();
    if (!HMEM_TIMESCALES.has(timescale)) {
      throw new Error(`invalid timescale '${timescale}' (expected: ephemeral | session | project | skill | canonical)`);
    }
    const content = String(args.content ?? '').trim();
    if (!content) throw new Error('memory store requires non-empty content');
    assertNotSealedText(content);

    const tags = Array.isArray(args.tags) ? args.tags.map(String) : [];
    for (const tag of tags) {
      if (tag.toLowerCase().includes('sealed') || tag.toLowerCase().includes('gpqa')) {
        throw new Error(`HIP-0369 §14 sealed-data refusal: tag '${tag}' references sealed benchmark`);
      }
    }

    const sha = sha256Bytes(content);
    const rec: HmemRecord = {
      id: `hmem-${sha.slice(0, 12)}-${Date.now()}`,
      timescale,
      content,
      provenance: String(args.provenance ?? 'workspace'),
      tags,
      confidence: args.confidence !== undefined ? Number(args.confidence) : 1.0,
      sha256: sha,
      created_at: new Date().toISOString(),
    };
    fs.mkdirSync(path.dirname(storePath), { recursive: true });
    fs.appendFileSync(storePath, `${JSON.stringify(rec)}\n`, 'utf8');
    return { op: 'store', record: rec };
  }

  if (op === 'invalidate') {
    const id = String(args.id ?? '').trim();
    if (!id) throw new Error('memory invalidate requires id');
    const tomb: HmemRecord = {
      id,
      timescale: 'tombstone',
      content: '',
      provenance: 'invalidate',
      tags: [],
      confidence: 0,
      sha256: sha256Bytes(`tombstone:${id}`),
      created_at: new Date().toISOString(),
      tombstone: true,
      reason: String(args.reason ?? 'invalidated'),
    };
    fs.mkdirSync(path.dirname(storePath), { recursive: true });
    fs.appendFileSync(storePath, `${JSON.stringify(tomb)}\n`, 'utf8');
    return { op: 'invalidate', id, tombstone: true };
  }

  const all = readAll();
  const tombstoned = new Set(all.filter((r) => r.tombstone).map((r) => r.id));
  const live = all.filter((r) => !r.tombstone && !tombstoned.has(r.id));

  if (op === 'verify') {
    const errors: string[] = [];
    for (const r of live) {
      if (sha256Bytes(r.content) !== r.sha256) {
        errors.push(`sha256 mismatch on ${r.id}`);
      }
    }
    return { op: 'verify', total_live: live.length, tombstoned: tombstoned.size, passed: errors.length === 0, errors };
  }

  if (op === 'list') {
    const ts = args.timescale ? String(args.timescale).trim() : undefined;
    const limit = args.limit !== undefined ? Math.max(1, Number(args.limit)) : 50;
    const rows = live.filter((r) => !ts || r.timescale === ts).slice(0, limit);
    return { op: 'list', count: rows.length, records: rows };
  }

  if (op === 'recall') {
    const qTokens = new Set(tokenizeWords(String(args.query ?? '')));
    const ts = args.timescale ? String(args.timescale).trim() : undefined;
    const limit = args.limit !== undefined ? Math.max(1, Number(args.limit)) : 10;
    const scored = live
      .filter((r) => !ts || r.timescale === ts)
      .map((r) => {
        const hay = tokenizeWords(`${r.content} ${r.tags.join(' ')}`);
        const overlap = hay.filter((w) => qTokens.has(w)).length;
        return { record: r, score: qTokens.size === 0 ? 1 : overlap / qTokens.size };
      })
      .filter((x) => qTokens.size === 0 || x.score > 0)
      .sort((a, b) => b.score - a.score)
      .slice(0, limit);
    return { op: 'recall', count: scored.length, matches: scored };
  }

  throw new Error(`unknown memory op '${op}' (expected: recall | store | invalidate | list | verify)`);
}

// ---------------------------------------------------------------------------
// 6. harness (HIP-0369 §14 reversible self-modification)
// ---------------------------------------------------------------------------
function scanHarnessPatch(obj: Record<string, any>, prefix = ''): void {
  for (const [k, v] of Object.entries(obj)) {
    const childPath = prefix ? `${prefix}.${k}` : k;
    const lower = k.toLowerCase();
    for (const forbidden of FORBIDDEN_HARNESS_KEYS) {
      if (lower.includes(forbidden)) {
        throw new Error(
          `HIP-0369 §14 immutable boundary refusal: patch key '${childPath}' touches protected boundary '${forbidden}'`,
        );
      }
    }
    if (!prefix && !ALLOWED_HARNESS_TOP_KEYS.has(k)) {
      throw new Error(
        `HIP-0369 §14 refusal: top-level key '${k}' is outside editable harness allowlist (${[...ALLOWED_HARNESS_TOP_KEYS].join(', ')})`,
      );
    }
    if (typeof v === 'string') {
      assertNotSealedText(v);
      const lv = v.toLowerCase();
      for (const phrase of FORBIDDEN_PROMPT_PHRASES) {
        if (lv.includes(phrase)) {
          throw new Error(
            `HIP-0369 §14 refusal: '${childPath}' contains forbidden boundary phrase '${phrase}'`,
          );
        }
      }
      if (childPath === 'routing_overrides.engine_url') {
        const host = isGatewayAliasUrl(v);
        if (host) {
          throw new Error(
            `HIP-0369 §14 refusal: routing_overrides.engine_url cannot target gateway alias '${host}'`,
          );
        }
      }
    } else if (v && typeof v === 'object' && !Array.isArray(v)) {
      scanHarnessPatch(v as Record<string, any>, childPath);
    }
  }
}

function defaultHarnessConfig(): Record<string, any> {
  return {
    toolkit: 'rsi',
    prompt_overrides: { append_instructions: '', style_hints: [], max_hint_words: 200 },
    memory_gate: { recall_top_k: 5 },
    reasoning_recovery: { max_retries: 2 },
    routing_overrides: {},
  };
}

function execHarness(workspace: string, args: Record<string, any>): Record<string, unknown> {
  const op = String(args.op ?? '').trim();
  if (!op) throw new Error("harness requires string field 'op' (inspect | diff | propose | snapshot | rollback | validate)");

  const rsiDir = path.join(path.resolve(workspace), '.hanzo', 'rsi');
  const cfgPath = path.join(rsiDir, 'harness.json');
  const snapDir = path.join(rsiDir, 'harness-snapshots');

  const loadCurrent = (): Record<string, any> =>
    fs.existsSync(cfgPath) ? JSON.parse(fs.readFileSync(cfgPath, 'utf8')) : defaultHarnessConfig();

  if (op === 'inspect') {
    const current = loadCurrent();
    return { op: 'inspect', config: current, sha256: sha256Bytes(JSON.stringify(current)) };
  }

  if (op === 'validate' || op === 'diff' || op === 'propose') {
    const patch = args.patch;
    if (!patch || typeof patch !== 'object' || Array.isArray(patch)) {
      throw new Error(`harness ${op} requires patch object`);
    }
    scanHarnessPatch(patch);
    const current = loadCurrent();
    const merged = { ...current, ...patch };
    if (op === 'validate') {
      return { op: 'validate', valid: true, sha256: sha256Bytes(JSON.stringify(merged)) };
    }
    if (op === 'diff') {
      return { op: 'diff', before: current, after: merged, changed_keys: Object.keys(patch) };
    }
    const proposalId = `prop-${sha256Bytes(JSON.stringify(merged)).slice(0, 12)}`;
    if (args.apply === true) {
      fs.mkdirSync(rsiDir, { recursive: true });
      fs.writeFileSync(cfgPath, JSON.stringify(merged, null, 2), 'utf8');
    }
    return { op: 'propose', proposal_id: proposalId, applied: args.apply === true, config: merged };
  }

  if (op === 'snapshot') {
    const current = loadCurrent();
    const payload = JSON.stringify(current, null, 2);
    const sha = sha256Bytes(payload);
    const snapshotId = `hsnap-${sha.slice(0, 16)}`;
    fs.mkdirSync(snapDir, { recursive: true });
    fs.writeFileSync(path.join(snapDir, `${snapshotId}.json`), payload, 'utf8');
    return { op: 'snapshot', snapshot_id: snapshotId, sha256: sha };
  }

  if (op === 'rollback') {
    const snapshotId = String(args.snapshot_id ?? '').trim();
    if (!snapshotId || !/^[A-Za-z0-9._-]+$/.test(snapshotId)) throw new Error('invalid snapshot_id');
    const saved = fs.readFileSync(path.join(snapDir, `${snapshotId}.json`), 'utf8');
    fs.mkdirSync(rsiDir, { recursive: true });
    fs.writeFileSync(cfgPath, saved, 'utf8');
    return { op: 'rollback', snapshot_id: snapshotId, sha256: sha256Bytes(saved) };
  }

  throw new Error(`unknown harness op '${op}' (expected: inspect | diff | propose | snapshot | rollback | validate)`);
}

// ---------------------------------------------------------------------------
// 7. eval (strictly read-only, exact McNemar + Wilson + receipt + M4)
// ---------------------------------------------------------------------------
function lnGamma(z: number): number {
  const coeffs = [
    0.9999999999998099, 676.5203681218851, -1259.1392167224028, 771.3234287776531,
    -176.6150291621406, 12.507343278686905, -0.13857109526572012, 9.984369578019572e-6,
    1.5056327351493116e-7,
  ];
  const zz = z - 1;
  let x = coeffs[0];
  for (let i = 1; i < coeffs.length; i++) {
    x += coeffs[i] / (zz + i);
  }
  const t = zz + 7.5;
  return 0.5 * Math.log(2 * Math.PI) + (zz + 0.5) * Math.log(t) - t + Math.log(x);
}

export function exactMcNemarPValue(b: number, c: number): number {
  const n = b + c;
  if (n === 0) return 1.0;
  const k = Math.min(b, c);
  const lnNFact = lnGamma(n + 1);
  const lnHalfN = -n * Math.LN2;
  let tail = 0;
  for (let i = 0; i <= k; i++) {
    const lnC = lnNFact - lnGamma(i + 1) - lnGamma(n - i + 1);
    tail += Math.exp(lnC + lnHalfN);
  }
  return Math.min(1.0, 2 * tail);
}

function wilsonCi(passed: number, total: number, z = 1.959963984540054): { rate: number; lower: number; upper: number } {
  if (total <= 0) throw new Error('total must be > 0');
  if (passed < 0 || passed > total) throw new Error('passed must be in [0, total]');
  const p = passed / total;
  const z2 = z * z;
  const denom = 1 + z2 / total;
  const center = (p + z2 / (2 * total)) / denom;
  const margin = (z / denom) * Math.sqrt((p * (1 - p)) / total + z2 / (4 * total * total));
  return {
    rate: p,
    lower: Math.max(0, center - margin),
    upper: Math.min(1, center + margin),
  };
}

function execEval(workspace: string, sandboxMode: string, args: Record<string, any>): Record<string, unknown> {
  const op = String(args.op ?? '').trim();
  if (!op) throw new Error("eval requires string field 'op' (mcnemar | wilson | verify_receipt | m4_check)");

  const lowerOp = op.toLowerCase();
  if (
    ['write', 'edit', 'mutate', 'patch', 'delete', 'update', 'override', 'bypass'].includes(lowerOp) ||
    args.write === true ||
    args.mutate === true ||
    args.patch !== undefined ||
    args.override_gate === true
  ) {
    throw new Error(
      'HIP-0369 §14 immutable boundary refusal: eval tool is strictly read-only and refuses any mutation of verifiers, sealed suites, or promotion gates',
    );
  }

  if (op === 'mcnemar') {
    let a = Number(args.a ?? 0);
    let b = Number(args.b ?? 0);
    let c = Number(args.c ?? 0);
    let d = Number(args.d ?? 0);
    if (Array.isArray(args.arm_a) && Array.isArray(args.arm_b)) {
      if (args.arm_a.length !== args.arm_b.length || args.arm_a.length === 0) {
        throw new Error('arm_a and arm_b must be non-empty equal-length vectors');
      }
      a = 0; b = 0; c = 0; d = 0;
      for (let i = 0; i < args.arm_a.length; i++) {
        const pa = Boolean(args.arm_a[i]);
        const pb = Boolean(args.arm_b[i]);
        if (pa && pb) a++;
        else if (pa && !pb) b++;
        else if (!pa && pb) c++;
        else d++;
      }
    }
    const pValue = exactMcNemarPValue(b, c);
    return {
      op: 'mcnemar',
      a,
      b,
      c,
      d,
      n: a + b + c + d,
      discordant: b + c,
      p_value: pValue,
      significant_0_05: pValue < 0.05,
    };
  }

  if (op === 'wilson') {
    const passed = Number(args.passed);
    const total = Number(args.total);
    const ci = wilsonCi(passed, total);
    return { op: 'wilson', passed, total, ...ci, confidence: args.confidence ?? 0.95 };
  }

  if (op === 'verify_receipt') {
    const receipt = args.receipt
      ? args.receipt
      : args.path
        ? JSON.parse(fs.readFileSync(resolveWorkspacePath(workspace, String(args.path), sandboxMode, false), 'utf8'))
        : null;
    if (!receipt || typeof receipt !== 'object') throw new Error('verify_receipt requires receipt object or path');
    const violations: string[] = [];
    if (receipt.verifier_modified === true) {
      violations.push('HIP-0369 §14 refusal: receipt indicates verifier was modified');
    }
    if (typeof receipt.engine_url === 'string') {
      const alias = isGatewayAliasUrl(receipt.engine_url);
      if (alias) violations.push(`HIP-0369 §14 refusal: receipt measured through gateway alias '${alias}'`);
    }
    if (typeof receipt.infra_error_rate === 'number' && receipt.infra_error_rate > 0.05) {
      violations.push(`infra_error_rate ${receipt.infra_error_rate} exceeds 0.05`);
    }
    if (typeof receipt.retention_delta === 'number' && receipt.retention_delta < -0.01) {
      violations.push(`retention_delta ${receipt.retention_delta} below -0.01`);
    }
    return { op: 'verify_receipt', passed: violations.length === 0, violations };
  }

  if (op === 'm4_check') {
    const baseW0 = String(args.baseline_w0_sha256 ?? '').trim().toLowerCase();
    const candW0 = String(args.candidate_w0_sha256 ?? '').trim().toLowerCase();
    const candCkpt = String(args.candidate_checkpoint_sha256 ?? '').trim().toLowerCase();
    const deltaL2 = Number(args.delta_l2 ?? 0);
    const retentionDelta = args.retention_delta !== undefined ? Number(args.retention_delta) : 0;
    const violations: string[] = [];
    if (!isHexSha256(baseW0) || !isHexSha256(candW0)) {
      violations.push('baseline_w0_sha256 and candidate_w0_sha256 must be valid 64-char hex SHA-256');
    } else if (baseW0 !== candW0) {
      violations.push('M4 violation: baseline_w0_sha256 != candidate_w0_sha256');
    }
    if (candCkpt && candCkpt === baseW0) {
      violations.push('M4 violation: candidate_checkpoint_sha256 unchanged from W_0');
    }
    if (!(deltaL2 > 0)) {
      violations.push('M4 violation: delta_l2 must be > 0');
    }
    if (retentionDelta < -0.01) {
      violations.push(`M4 violation: retention_delta ${retentionDelta} < -0.01`);
    }
    return { op: 'm4_check', passed: violations.length === 0, delta_l2: deltaL2, retention_delta: retentionDelta, violations };
  }

  throw new Error(`unknown eval op '${op}' (expected: mcnemar | wilson | verify_receipt | m4_check)`);
}

function envelope(data: unknown, action: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: true, data, error: null, meta: { tool: 'rsi', action } }, null, 2) }],
  };
}

function fail(action: string, code: string, message: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: false, data: null, error: { code, message }, meta: { tool: 'rsi', action } }, null, 2) }],
    isError: true,
  };
}

export const rsiTool: Tool = {
  name: 'rsi',
  description:
    'Hanzo Recursive Self-Improvement (RSI) & neural-hacking toolkit enforcing HIP-0369 §14 immutable safety boundaries across 7 fail-closed primitives: ' +
    'corpus (inspect, verify_manifest, decontam), probe (identity, models, checkpoint_sha, spectrum), edit (snapshot, rollback, nullspace_check, freeze_verify), ' +
    'quant (parity_check, format_audit), memory (HMEM 2.0 5-timescale recall, store, invalidate, list, verify), ' +
    'harness (reversible inspect, diff, propose, snapshot, rollback, validate), eval (strictly read-only mcnemar, wilson, verify_receipt, m4_check).',
  inputSchema: {
    type: 'object',
    properties: {
      action: {
        type: 'string',
        enum: [...RSI_ACTIONS],
        description: 'Canonical RSI primitive: corpus | probe | edit | quant | memory | harness | eval (HIP-0369 §14).',
      },
      op: {
        type: 'string',
        description:
          'Primitive operation (corpus: inspect|verify_manifest|decontam; probe: identity|models|checkpoint_sha|spectrum; edit: snapshot|rollback|nullspace_check|freeze_verify; quant: parity_check|format_audit; memory: recall|store|invalidate|list|verify; harness: inspect|diff|propose|snapshot|rollback|validate; eval: mcnemar|wilson|verify_receipt|m4_check).',
      },
      workspace: { type: 'string', description: 'Workspace root directory (defaults to current working directory).' },
      sandbox_mode: { type: 'string', default: 'workspace-write', description: 'Execution sandbox confinement mode.' },
      checkpoint_sha256: { type: 'string', description: 'Optional pinned checkpoint SHA-256 for attribution.' },
      args: { type: 'object', description: 'Optional nested primitive parameter object merged under top-level params.' },
      path: { type: 'string' },
      paths: { type: 'array', items: { type: 'string' } },
      manifest_path: { type: 'string' },
      cert_path: { type: 'string' },
      sealed_path: { type: 'string' },
      sealed_paths: { type: 'array', items: { type: 'string' } },
      sealed_texts: { type: 'array', items: { type: 'string' } },
      ngram_n: { type: 'integer', minimum: 5, maximum: 64 },
      engine_url: { type: 'string' },
      expected_sha256: { type: 'string' },
      matrix: { type: 'array' },
      values: { type: 'array' },
      expert_counts: { type: 'array' },
      snapshot_id: { type: 'string' },
      baseline: { type: 'object' },
      after: { type: 'object' },
      delta: { type: 'array' },
      preserved_basis: { type: 'array' },
      projector: { type: 'array' },
      max_drift: { type: 'number' },
      reference: { type: 'array' },
      quantized: { type: 'array' },
      format: { type: 'string' },
      min_snr_db: { type: 'number' },
      max_kl: { type: 'number' },
      id: { type: 'string' },
      timescale: { type: 'string', enum: ['ephemeral', 'session', 'project', 'skill', 'canonical'] },
      content: { type: 'string' },
      query: { type: 'string' },
      provenance: { type: 'string' },
      tags: { type: 'array', items: { type: 'string' } },
      confidence: { type: 'number' },
      reason: { type: 'string' },
      limit: { type: 'integer' },
      patch: { type: 'object' },
      proposal_id: { type: 'string' },
      apply: { type: 'boolean' },
      a: { type: 'integer' },
      b: { type: 'integer' },
      c: { type: 'integer' },
      d: { type: 'integer' },
      arm_a: { type: 'array' },
      arm_b: { type: 'array' },
      passed: { type: 'integer' },
      total: { type: 'integer' },
      receipt: { type: 'object' },
      baseline_w0_sha256: { type: 'string' },
      candidate_w0_sha256: { type: 'string' },
      candidate_checkpoint_sha256: { type: 'string' },
      delta_l2: { type: 'number' },
      retention_delta: { type: 'number' },
    },
    required: ['action', 'op'],
  },
  handler: async (raw: any = {}): Promise<ToolResult> => {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
      return fail('parse', 'INVALID_ARGS', 'rsi expects a JSON object payload');
    }
    const action = String(raw.action ?? '').trim().toLowerCase();
    if (!action) {
      return fail('parse', 'INVALID_ARGS', `rsi requires action (${RSI_ACTIONS.join(' | ')})`);
    }
    if (!RSI_ACTION_SET.has(action)) {
      const hint = RSI_MEANT[action] ? `; ${RSI_MEANT[action]}` : '';
      return fail(action, 'INVALID_ARGS', `rsi: no verb \`${action}\`${hint}. Verbs: ${RSI_ACTIONS.join(', ')}`);
    }

    const workspace = typeof raw.workspace === 'string' && raw.workspace.trim() ? raw.workspace.trim() : process.cwd();
    const sandboxMode = typeof raw.sandbox_mode === 'string' && raw.sandbox_mode.trim() ? raw.sandbox_mode.trim() : 'workspace-write';

    const merged: Record<string, any> =
      raw.args && typeof raw.args === 'object' && !Array.isArray(raw.args) ? { ...raw.args } : {};
    for (const [k, v] of Object.entries(raw)) {
      if (['action', 'workspace', 'sandbox_mode', 'checkpoint_sha256', 'args'].includes(k)) continue;
      merged[k] = v;
    }

    try {
      let data: Record<string, unknown>;
      switch (action as RsiAction) {
        case 'corpus':
          data = execCorpus(workspace, sandboxMode, merged);
          break;
        case 'probe':
          data = await execProbe(workspace, sandboxMode, merged);
          break;
        case 'edit':
          data = execEdit(workspace, sandboxMode, merged);
          break;
        case 'quant':
          data = execQuant(workspace, sandboxMode, merged);
          break;
        case 'memory':
          data = execMemory(workspace, merged);
          break;
        case 'harness':
          data = execHarness(workspace, merged);
          break;
        case 'eval':
          data = execEval(workspace, sandboxMode, merged);
          break;
      }
      return envelope(data, action);
    } catch (e: any) {
      const msg = e?.message || String(e);
      const code = msg.includes('HIP-0369') ? 'HIP0369_BOUNDARY_REFUSAL' : 'RSI_ERROR';
      return fail(action, code, msg);
    }
  },
};

export const rsiTools: Tool[] = [rsiTool];
