import type { ToolResult } from '../types/index.js';

const VALID_GPU_CLASSES = new Set(['p1', 'p2', 'p3', 'p4']);
const VALID_DISPATCH_KINDS = new Set(['build', 'test', 'train', 'bench']);
const SAFE_DISPATCH_ID_RE = /^[A-Za-z0-9._:-]+$/;
let gpuJobSeq = 1;

export function apiBase(): string {
  const raw =
    process.env.RESEARCH_BASE ||
    process.env.HANZO_API_BASE ||
    process.env.HANZO_API_URL ||
    process.env.HANZO_CLOUD_API ||
    process.env.API_URL ||
    'https://api.hanzo.ai';
  return raw.trim().replace(/\/+$/, '').replace(/\/v1$/, '');
}

export function qs(params: Record<string, string | undefined>): string {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== '') p.set(k, v);
  }
  const s = p.toString();
  return s ? `?${s}` : '';
}

export function decodeFrames(body: string): any[] {
  const out: any[] = [];
  let data = '';
  const flush = () => {
    const payload = data.trim();
    data = '';
    if (!payload || payload === '[DONE]') return;
    try {
      out.push(JSON.parse(payload));
    } catch {}
  };
  for (const line of body.split(/\r?\n/)) {
    if (!line.trim()) {
      flush();
      continue;
    }
    if (line.startsWith('data:')) {
      const rest = line.slice(5);
      if (data) data += '\n';
      data += rest.startsWith(' ') ? rest.slice(1) : rest;
    }
  }
  flush();
  return out;
}

export function foldStream(events: any[]): Record<string, unknown> {
  const errEvt = events.find((e) => e?.type === 'error');
  if (errEvt) throw new Error(String(errEvt.error || 'answer failed'));

  let answer = '';
  let sources: Array<Record<string, string>> = [];
  let followUps: unknown[] = [];
  let done = false;

  const mapSource = (s: any) => ({
    url: typeof s?.url === 'string' ? s.url : '',
    title: typeof s?.title === 'string' ? s.title : '',
    favicon: typeof s?.favicon === 'string' ? s.favicon : '',
  });

  for (const e of events) {
    switch (e?.type) {
      case 'text':
        answer += typeof e.delta === 'string' ? e.delta : '';
        break;
      case 'sources':
        if (Array.isArray(e.sources)) sources = e.sources.map(mapSource);
        break;
      case 'follow_ups':
        if (Array.isArray(e.questions)) followUps = e.questions;
        break;
      case 'done':
        done = true;
        if (typeof e.answer === 'string' && e.answer) answer = e.answer;
        if (Array.isArray(e.sources) && e.sources.length) sources = e.sources.map(mapSource);
        break;
    }
  }
  if (!answer) throw new Error('stream ended without an answer');
  return {
    mode: 'research',
    answer,
    sources,
    follow_ups: followUps,
    complete: done,
  };
}

export function envelope(data: unknown, action: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: true, data, error: null, meta: { tool: 'research', action } }, null, 2) }],
  };
}

export function fail(action: string, code: string, message: string): ToolResult {
  return {
    content: [{ type: 'text', text: JSON.stringify({ ok: false, data: null, error: { code, message }, meta: { tool: 'research', action } }, null, 2) }],
    isError: true,
  };
}

export function nonEmpty(v: unknown): string | undefined {
  if (typeof v !== 'string') return undefined;
  const s = v.trim();
  return s ? s : undefined;
}

export function nextGpuJobId(): string {
  return `gpu-${Date.now()}-${gpuJobSeq++}`;
}

export function validateQueueClass(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const normalized = (nonEmpty(raw) ?? 'p2').toLowerCase();
  if (VALID_GPU_CLASSES.has(normalized)) {
    return { ok: true, value: normalized };
  }
  return { ok: false, error: `class must be one of: p1, p2, p3, p4 (got "${normalized}")` };
}

export function validateQueueTarget(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const target = nonEmpty(raw) ?? 'any';
  if (/^[A-Za-z0-9._-]+$/.test(target)) {
    return { ok: true, value: target };
  }
  return { ok: false, error: `invalid target "${target}": expected node name or "any"` };
}

export function validateDispatchKind(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const normalized = (nonEmpty(raw) ?? '').toLowerCase();
  if (!normalized) {
    return { ok: false, error: 'kind required for dispatch: one of build, test, train, bench' };
  }
  if (VALID_DISPATCH_KINDS.has(normalized)) {
    return { ok: true, value: normalized };
  }
  return { ok: false, error: `kind must be one of: build, test, train, bench (got "${normalized}")` };
}

export function validateDispatchId(raw: unknown): { ok: true; value: string } | { ok: false; error: string } {
  const id = nonEmpty(raw);
  if (!id) {
    return { ok: false, error: 'id required for dispatch cancel' };
  }
  if (!SAFE_DISPATCH_ID_RE.test(id) || /^\.+$/.test(id)) {
    return { ok: false, error: `invalid dispatch id "${id}"` };
  }
  return { ok: true, value: id };
}

export function validatePositiveInt(
  name: string,
  raw: unknown,
): { ok: true; value?: number } | { ok: false; error: string } {
  if (raw === undefined || raw === null) return { ok: true };
  if (typeof raw !== 'number' || !Number.isInteger(raw) || raw <= 0) {
    return { ok: false, error: `${name} must be a positive integer (> 0)` };
  }
  return { ok: true, value: raw };
}
