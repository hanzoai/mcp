/**
 * Views over `/v1/flow/namespaces/runs/activities` (`research` action=jobs, and action=status for one run).
 *
 * The engine returns a run with its command twice and lists oldest first. These
 * functions project that into what an agent needs: a compact summary and the newest
 * runs first. Mirrors rust/src/tools/queue_view.rs and `hanzo science jobs` in
 * the CLI.
 */

type Json = Record<string, any>;

const STATE_PREFIX = 'ACTIVITY_TASK_STATE_';

export function statusOf(a: Json): string {
  const s = typeof a?.status === 'string' ? a.status : '';
  return s.startsWith(STATE_PREFIX) ? s.slice(STATE_PREFIX.length) : s;
}

export function idOf(a: Json): string {
  return a?.execution?.workflowId ?? '';
}

function timeOf(a: Json, key: string): number | undefined {
  const t = Date.parse(a?.[key]);
  return Number.isNaN(t) ? undefined : t;
}

/** A span as a person reads it: 45s, 12m, 5h, 3d. */
export function span(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 120) return `${s}s`;
  if (s < 7200) return `${Math.floor(s / 60)}m`;
  if (s < 172_800) return `${Math.floor(s / 3600)}h`;
  return `${Math.floor(s / 86_400)}d`;
}

function clip(s: string, max: number): string {
  const flat = s.split(/\s+/).filter(Boolean).join(' ');
  const chars = Array.from(flat);
  return chars.length > max ? `${chars.slice(0, max).join('')}…` : flat;
}

/**
 * What matters about one job. The command appears only with `full`, and then
 * once; a job nobody has touched says how long it has waited.
 */
export function summary(a: Json, now: number, full: boolean): Json {
  const out: Json = {};
  const put = (k: string, v: unknown) => {
    if (v !== undefined && v !== null && v !== '') out[k] = v;
  };
  const status = statusOf(a);
  const result = a?.result ?? {};
  const first = (...keys: string[]) => keys.map((k) => result[k]).find((v) => v !== undefined && v !== null);
  put('id', idOf(a));
  put('status', status);
  put('type', a?.type?.name);
  put('queue', a?.taskQueue);
  put('worker', a?.identity);
  if (typeof a?.attempt === 'number') {
    put('attempt', typeof a.maximumAttempts === 'number' ? `${a.attempt}/${a.maximumAttempts}` : String(a.attempt));
  }
  put('deferCount', a?.deferCount);
  put('lastBusyReason', a?.lastBusyReason);
  put('notBefore', a?.notBefore);
  if (typeof a?.failureCause === 'string') put('failureCause', full ? a.failureCause : clip(a.failureCause, 400));
  put('startTime', a?.startTime);
  put('closeTime', a?.closeTime);
  const ms = first('duration_ms', 'durationMs');
  const start = timeOf(a, 'startTime');
  const close = timeOf(a, 'closeTime');
  if (typeof ms === 'number') put('duration', span(ms));
  else if (start !== undefined && close !== undefined) put('duration', span(close - start));
  put('exitCode', first('exit_code', 'exitCode'));
  const refs = (Array.isArray(result.artifacts) ? result.artifacts : [])
    .map((x: Json) => x?.ref ?? x?.sha256)
    .filter(Boolean);
  if (refs.length) out.artifacts = refs;
  // A retry (attempt 2 on, or a recorded failure) has been offered already.
  const untouched = (typeof a?.attempt === 'number' ? a.attempt : 1) <= 1 && a?.failureCause === undefined;
  if (status === 'SCHEDULED' && a?.lastBusyReason === undefined && untouched) {
    out.waiting =
      start !== undefined
        ? `not yet offered to a worker (age ${span(now - start)})`
        : 'not yet offered to a worker';
  }
  if (full) put('command', a?.input?.command);
  return out;
}

export interface Filter {
  status?: string;
  study?: string;
  queue?: string;
  target?: string;
  since?: number;
}

/** `30m`, `2h`, `7d`, `90s` before `now`, a `YYYY-MM-DD` date, or an RFC 3339 time. Nothing else. */
export function parseSince(raw: string, now: number): number {
  const s = raw.trim();
  const m = /^(\d+)([smhd])$/.exec(s);
  if (m) {
    const unit = { s: 1, m: 60, h: 3600, d: 86_400 }[m[2] as 's' | 'm' | 'h' | 'd'];
    return now - Number(m[1]) * unit * 1000;
  }
  const date = /^\d{4}-\d{2}-\d{2}$/.test(s);
  const stamp = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/i.test(s);
  const t = date || stamp ? Date.parse(s) : NaN;
  if (Number.isNaN(t) || (date && new Date(t).toISOString().slice(0, 10) !== s)) {
    throw new Error(`since takes a span like 30m, 2h, 7d or a date like 2026-12-01 (got "${s}")`);
  }
  return t;
}

function normStatus(s: string): string {
  const u = s.trim().toUpperCase();
  const bare = u.startsWith(STATE_PREFIX) ? u.slice(STATE_PREFIX.length) : u;
  return bare === 'CANCELLED' ? 'CANCELED' : bare;
}

function slug(raw: string): string {
  const head = raw.trim().split('.')[0] ?? '';
  const out = head
    .replace(/[^A-Za-z0-9_-]/g, '')
    .toLowerCase()
    .replace(/[_-]+/g, '-')
    .replace(/^-+|-+$/g, '');
  return out || 'machine';
}

/** Hosts a queue name serves: `queue:<host>.pN` and `queue:<org>.<host>.pN`. */
function queueHosts(queue: string): string[] {
  const q = queue.startsWith('queue:') ? queue.slice(6) : queue;
  const parts = q.split('.');
  if (parts.length > 1 && /^p\d$/.test(parts[parts.length - 1])) parts.pop();
  return parts;
}

/** A device id as a worker polls it: `dev_` or `src_` and 32 hex digits. */
const DEVICE_ID = /^(dev|src)_[0-9a-f]{32}$/i;

/** True when `raw` names a machine by something other than `any` or a device id. */
export function needsLookup(raw: string): boolean {
  return raw.toLowerCase() !== 'any' && !DEVICE_ID.test(raw);
}

const bareName = (n: string): string => n.trim().toLowerCase().replace(/\.local$/, '');

/**
 * The device id a machine name stands for. Matches the name exactly, ignoring case
 * and a `.local` suffix on either side. `any` and ids pass through untouched; no
 * match or several is an error, never a fallback to `any`.
 */
export function resolveMachine(
  raw: string,
  devices: Json[],
): { ok: true; value: string } | { ok: false; error: string } {
  if (!needsLookup(raw)) return { ok: true, value: raw };
  const want = bareName(raw);
  const hits = devices.filter((d) => typeof d?.name === 'string' && bareName(d.name) === want);
  if (hits.length === 1) return { ok: true, value: String(hits[0].id) };
  if (hits.length > 1) {
    const ids = hits.map((d) => d.id).join(', ');
    return { ok: false, error: `machine "${raw}" matches more than one device: ${ids}; pass one of these ids as target` };
  }
  const names = devices.map((d) => d?.name).filter((n): n is string => typeof n === 'string' && n !== '');
  return {
    ok: false,
    error: `no machine named "${raw}"; known machines: ${names.length ? names.join(', ') : '(none linked)'}`,
  };
}

function bareQueue(q: string): string {
  return q.startsWith('queue:') ? q.slice(6) : q;
}

function matches(a: Json, f: Filter): boolean {
  const queue: string = a?.taskQueue ?? '';
  if (f.status && normStatus(f.status) !== statusOf(a)) return false;
  if (f.study && a?.input?.study_id !== f.study) return false;
  if (f.queue && bareQueue(queue) !== bareQueue(f.queue)) return false;
  if (f.target) {
    const t = slug(f.target);
    if (!queueHosts(queue).includes(f.target) && !queueHosts(queue).includes(t) && a?.input?.target_machine !== t) return false;
  }
  if (f.since !== undefined) {
    const t = timeOf(a, 'startTime');
    if (t === undefined || t < f.since) return false;
  }
  return true;
}

/** The matching jobs, newest first, at most `limit`. */
export function select(acts: Json[], f: Filter, limit: number): Json[] {
  const key = (x: Json) => `${x?.startTime ?? ''}\u0000${idOf(x)}`;
  return acts
    .filter((a) => matches(a, f))
    .sort((a, b) => (key(a) < key(b) ? 1 : key(a) > key(b) ? -1 : 0))
    .slice(0, limit);
}

/** The `(workflowId, runId)` of a job named by either, preferring a live run. */
export function resolveRun(acts: Json[], id: string): { workflowId: string; runId: string } | undefined {
  const pair = (a: Json) =>
    a?.execution?.workflowId && a?.execution?.runId
      ? { workflowId: a.execution.workflowId as string, runId: a.execution.runId as string }
      : undefined;
  const byWf = acts.filter((a) => idOf(a) === id);
  const live = byWf.find((a) => !/COMPLETED|FAILED|CANCEL|TERMINATED|TIMED_OUT/.test(statusOf(a)));
  const hit = live ?? byWf[0] ?? acts.find((a) => a?.execution?.runId === id);
  return hit ? pair(hit) : undefined;
}

export function entries(page: any): Json[] {
  if (Array.isArray(page?.activities)) return page.activities;
  if (Array.isArray(page)) return page;
  return [];
}

export function nextCursor(page: any): string | undefined {
  const c = page?.nextCursor ?? page?.next_cursor;
  return typeof c === 'string' && c.trim() ? c.trim() : undefined;
}

const MAX_ARTIFACT_PATHS = 16;

/**
 * Workspace-relative file paths the worker uploads as artifacts: an array of at
 * most 16 strings, none absolute, none with a `..` segment. Returns the cleaned
 * list or the reason it was refused.
 */
export function artifactPaths(raw: unknown): { ok: true; value: string[] } | { ok: false; error: string } {
  if (!Array.isArray(raw)) return { ok: false, error: 'artifact_paths must be an array of strings' };
  if (raw.length > MAX_ARTIFACT_PATHS) {
    return { ok: false, error: `artifact_paths takes at most ${MAX_ARTIFACT_PATHS} entries (got ${raw.length})` };
  }
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== 'string') return { ok: false, error: 'artifact_paths must be an array of strings' };
    const p = item.trim();
    if (!p || p.includes('\0')) return { ok: false, error: 'artifact path cannot be empty' };
    if (p.startsWith('/') || p.startsWith('\\') || /^[A-Za-z]:/.test(p)) {
      return { ok: false, error: `artifact path "${p}" must be relative to the job workspace, not absolute` };
    }
    if (p.split(/[\\/]/).includes('..')) {
      return { ok: false, error: `artifact path "${p}" must not contain ".."` };
    }
    out.push(p);
  }
  return { ok: true, value: out };
}
