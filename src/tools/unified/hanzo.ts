/**
 * `hanzo`: the door to Hanzo Cloud (HIP-0300). Mirrors rust/src/tools/hanzo_tool.rs.
 *
 * `list`, `describe` and `call` over what the cloud publishes at `GET /v1` and `GET /v1/<svc>`,
 * read on demand and revalidated by ETag. A unary or job call goes through `/v1/mcp`, which keeps
 * credential and authority operations off the agent surface; a stream is read at its own address
 * once that same door says it serves the operation. `iam` `whoami` and `use` are answered here.
 * A failure is `{code, why}`.
 */

import { randomUUID } from 'node:crypto';
import { Ctx, Tool, ToolResult } from '../../types/index.js';
import {
  envHanzoKey,
  hanzoClaims,
  liveHanzoIdentities,
  NO_KEY,
  resolveHanzoApiBase,
  resolveHanzoToken,
  SIGNED_OUT_TEXT,
  useHanzoIdentity,
  usingHanzoIdentity,
} from '../hanzo-auth.js';
import { send } from '../retry.js';

const ACTIONS = ['list', 'describe', 'call'];
const LOCAL: Record<string, string> = { whoami: 'Who is acting', use: 'Act as another identity in this process: args {identity}' };
const FIELDS = ['action', 'svc', 'verb', 'args', 'as', 'org'];
/** The write that starts a coding run: a request id makes a repeat answer the first run. */
const STARTS_A_RUN = 'post_agent_coding';
const STREAM_BYTES = 1 << 20;
const STREAM_MS = 600_000;

class Fail extends Error {
  constructor(readonly code: string, why: string) {
    super(why);
  }
}

interface Who {
  token: string;
  org: string;
}

/** ETag and body by (url, token, org): what one identity may see is never answered to another. */
const cache = new Map<string, { etag: string; body: any }>();

function headers(who: Who): Record<string, string> {
  const h: Record<string, string> = {};
  if (who.token) h.Authorization = `Bearer ${who.token}`;
  if (who.org) h['X-Org-Id'] = who.org;
  return h;
}

function statusFail(status: number, raw: string): Fail {
  if (status === 401) return new Fail('SIGNED_OUT', SIGNED_OUT_TEXT);
  let body: any = {};
  try {
    body = JSON.parse(raw) ?? {};
  } catch {
    // Not JSON: the status says it.
  }
  const why = [body.why, body.message, body.detail, body.error].find((v) => typeof v === 'string') ?? `HTTP ${status}`;
  const code =
    status === 410 ? 'GONE'
    : typeof body.code === 'string' ? body.code
    : status === 403 ? 'FORBIDDEN'
    : status === 404 ? 'NOT_FOUND'
    : 'UPSTREAM';
  return new Fail(code, why);
}

async function read(path: string, who: Who): Promise<any> {
  const url = `${resolveHanzoApiBase()}${path}`;
  const key = JSON.stringify([url, who.token, who.org]);
  const held = cache.get(key);
  const res = await send(
    url,
    { headers: { ...headers(who), ...(held ? { 'If-None-Match': held.etag } : {}) }, redirect: 'manual' },
    true,
  );
  if (res.status === 304 && held) return held.body;
  const raw = await res.text();
  if (!res.ok) throw statusFail(res.status, raw);
  let body: any;
  try {
    body = JSON.parse(raw);
  } catch {
    throw new Fail('UPSTREAM', `unreadable answer: ${raw.slice(0, 200)}`);
  }
  const etag = res.headers.get('etag');
  if (etag) cache.set(key, { etag, body });
  return body;
}

let seq = 0;

/** One `tools/call` on `/v1/mcp`: the answer's text, parsed where it is JSON. */
async function mcp(name: string, args: unknown, who: Who, repeat: boolean): Promise<any> {
  const res = await send(
    `${resolveHanzoApiBase()}/v1/mcp`,
    {
      method: 'POST',
      headers: { ...headers(who), 'Content-Type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: ++seq, method: 'tools/call', params: { name, arguments: args } }),
      redirect: 'manual',
    },
    repeat,
  );
  const raw = await res.text();
  if (!res.ok) throw statusFail(res.status, raw);
  let body: any;
  try {
    body = JSON.parse(raw);
  } catch {
    throw new Fail('UPSTREAM', `unreadable answer: ${raw.slice(0, 200)}`);
  }
  if (body.error) throw new Fail('REFUSED', body.error.message || 'refused');
  const result = body.result ?? body;
  const said = result?.content?.[0]?.text;
  if (result?.isError) throw new Fail('REFUSED', said ?? 'refused');
  if (typeof said !== 'string') return result;
  try {
    return JSON.parse(said);
  } catch {
    return said;
  }
}

/** The operations `GET /v1/<svc>` lists. A svc that reads its own root has no index. */
async function operations(svc: string, who: Who): Promise<any[]> {
  const index = await read(`/v1/${svc}`, who);
  if (index?.name === svc && Array.isArray(index.operations)) return index.operations;
  throw new Fail('NO_INDEX', `GET /v1/${svc} publishes no verbs`);
}

async function list(who: Who) {
  const root = await read('/v1', who);
  if (!Array.isArray(root?.capabilities)) throw new Fail('UPSTREAM', 'GET /v1 lists no capabilities');
  const rows = root.capabilities.map((c: any) => ({ svc: c.name, does: c.description }));
  if (!rows.some((r: any) => r.svc === 'iam')) rows.push({ svc: 'iam', does: 'Identity' });
  return rows;
}

async function describe(svc: string, verb: string, who: Who) {
  const local = svc === 'iam' ? LOCAL : {};
  if (verb) {
    if (Object.hasOwn(local, verb)) return { in: { type: 'object' }, out: {}, does: local[verb] };
    const detail = await read(`/v1/${svc}?verb=${encodeURIComponent(verb)}`, who);
    if (detail?.verb !== verb) throw new Fail('NOT_FOUND', `${svc} describes no verb ${verb}`);
    return { in: detail.in, out: detail.out };
  }
  const rows: any[] = Object.entries(local).map(([v, does]) => ({ verb: v, kind: 'unary', does }));
  try {
    for (const o of await operations(svc, who)) {
      if (!Object.hasOwn(local, o.verb)) rows.push({ verb: o.verb, kind: o.kind, does: o.does });
    }
  } catch (e) {
    if (!rows.length) throw e;
  }
  return rows;
}

/** A published address with its `{name}` segments taken out of `input`; only `/v1/...` on this cloud. */
export function address(href: string, input: Record<string, unknown>): string {
  if (!href.startsWith('/v1/') || /\/\/|[?#\\%]|(^|\/)\.\.?(\/|$)/.test(href)) {
    throw new Fail('BAD_ADDRESS', `not a cloud address: ${href}`);
  }
  return href.replace(/\{([^}/]+)\}/g, (_, name) => {
    const v = input[name];
    if (typeof v !== 'string' && typeof v !== 'number') throw new Fail('INVALID_ARGS', `Required: ${name}`);
    delete input[name];
    const s = String(v);
    if (s === '' || s === '.' || s === '..') throw new Fail('INVALID_ARGS', `not a path value: ${name}`);
    return encodeURIComponent(s);
  });
}

/**
 * A server-sent stream, each event reported as progress, until it ends, the caller
 * cancels, or a bound is reached.
 */
async function stream(row: any, input: Record<string, unknown>, who: Who, ctx: Ctx) {
  // The same door that withholds an operation from a unary call withholds it here.
  await mcp('describe', { op: row.operationId, input: {} }, who, true);
  const method = String(row.method ?? '').toUpperCase();
  let url = `${resolveHanzoApiBase()}${address(String(row.href ?? ''), input)}`;
  const query = method === 'GET' || method === 'DELETE';
  if (query && Object.keys(input).length) {
    url += `?${new URLSearchParams(Object.entries(input).map(([k, v]) => [k, typeof v === 'string' ? v : JSON.stringify(v)]))}`;
  }
  const stop = new AbortController();
  const abort = () => stop.abort();
  const timer = setTimeout(abort, STREAM_MS);
  ctx.signal?.addEventListener('abort', abort, { once: true });
  if (ctx.signal?.aborted) abort();
  const events: unknown[] = [];
  let seen = 0;
  let size = 0;
  let truncated = false;
  let rest = '';
  const take = (line: string) => {
    if (!line.startsWith('data:')) return;
    const data = line.slice(5).trim();
    ctx.progress?.(++seen, data);
    if (data === '[DONE]') return;
    try {
      events.push(JSON.parse(data));
    } catch {
      events.push(data);
    }
  };
  const decoder = new TextDecoder();
  try {
    const res = await fetch(url, {
      method,
      headers: { ...headers(who), Accept: 'text/event-stream', ...(query ? {} : { 'Content-Type': 'application/json' }) },
      body: query ? undefined : JSON.stringify(input),
      redirect: 'manual',
      signal: stop.signal,
    });
    if (!res.ok || !res.body) throw statusFail(res.status, await res.text());
    const reader = res.body.getReader();
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      const chunk = value.subarray(0, STREAM_BYTES - size);
      size += chunk.length;
      const lines = (rest + decoder.decode(chunk, { stream: true })).split('\n');
      rest = lines.pop() ?? '';
      lines.forEach(take);
      if (size >= STREAM_BYTES) {
        truncated = true;
        await reader.cancel();
        break;
      }
    }
  } catch (e) {
    if (ctx.signal?.aborted) throw new Fail('CANCELLED', 'cancelled by the caller');
    if (!stop.signal.aborted) throw e;
    truncated = true;
  } finally {
    clearTimeout(timer);
    ctx.signal?.removeEventListener('abort', abort);
  }
  take(rest + decoder.decode());
  return { events, truncated };
}

/** A connection's raw token stays with the cloud broker. */
function gate(svc: string, op: string) {
  const id = op.toLowerCase();
  const of = (name: string) => svc === name || id.startsWith(`${name}.`) || id.split(/[_-]/)[1] === name;
  if ((of('provider') || of('connection')) && id.includes('token')) {
    throw new Fail('WITHHELD', "a connection's token stays with the cloud broker");
  }
}

async function call(svc: string, verb: string, input: Record<string, unknown>, who: Who, ctx: Ctx) {
  // The id as the cloud spells it: the verb itself where it is still a whole id.
  const spelled = verb.includes('_') ? verb : `${svc}.${verb}`;
  gate(svc, spelled);
  if (!who.token) throw new Fail('NOT_AUTHENTICATED', NO_KEY);
  // The operation is one `svc` lists, never a name the caller spells past it.
  let row: any;
  try {
    row = (await operations(svc, who)).find((o) => o.verb === verb);
    if (!row) throw new Fail('NOT_FOUND', `${svc} has no verb ${verb}`);
  } catch (e) {
    if (!(e instanceof Fail) || e.code !== 'NO_INDEX') throw e;
    row = { operationId: spelled };
  }
  const op = String(row.operationId);
  gate(svc, op);
  if (row.kind === 'stream') return stream(row, input, who, ctx);
  if (op === STARTS_A_RUN) input.requestId ||= randomUUID();
  const repeat = String(row.method).toUpperCase() === 'GET' || typeof input.requestId === 'string';
  const out: any = await mcp(svc, { op, input }, who, repeat);
  if (row.kind !== 'job') return out;
  const id = out?.id ?? out?.data?.id;
  return id === undefined || id === null ? out : { id };
}

function keyPrefix(k: string): string {
  if (k.startsWith('sk-')) return 'sk-…';
  if (k.startsWith('pk-')) return 'pk-…';
  return '…';
}

/** Who is acting, and how that was decided. Never a token: a key is its prefix. */
export function whoami(as?: string) {
  const using = usingHanzoIdentity();
  const named = as ?? using;
  const envKey = envHanzoKey();
  if (envKey && !named) return { authenticated: true, source: 'env', using, key: keyPrefix(envKey) };
  const token = resolveHanzoToken(as);
  if (!token) return { authenticated: false, source: null, using, message: NO_KEY };
  const claims = hanzoClaims(token) ?? {};
  const claim = (k: string): string | null => (typeof claims[k] === 'string' && claims[k] ? claims[k] : null);
  const active = named ?? liveHanzoIdentities()?.find((i) => i.active)?.key;
  return {
    authenticated: true,
    source: 'login',
    using,
    identity: active ?? (claim('owner') && claim('name') ? `${claim('owner')}/${claim('name')}` : null),
    email: claim('email'),
    name: claim('displayName') ?? claim('name'),
    org: claim('owner'),
    orgs: Array.isArray(claims.orgs) ? claims.orgs : [],
  };
}

function identity(verb: string, input: Record<string, unknown>, as?: string) {
  if (verb === 'whoami') return whoami(as);
  const id = typeof input.identity === 'string' ? input.identity.trim() : '';
  if (!useHanzoIdentity(id || null)) throw new Fail('NOT_AUTHENTICATED', `no usable login for ${id}`);
  return id ? { ...whoami(), scope: 'this MCP process only' } : { using: null, scope: 'this MCP process only' };
}

async function answer(raw: unknown, ctx: Ctx): Promise<unknown> {
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) throw new Fail('INVALID_ARGS', 'arguments: an object');
  const stray = Object.keys(raw).filter((k) => !FIELDS.includes(k));
  if (stray.length) throw new Fail('INVALID_ARGS', `unknown: ${stray.join(', ')}; the verb's input goes in args`);
  const { action, args, ...rest } = raw as any;
  const { as: asked, org: scope, ...named } = rest;
  if ([asked, scope].some((v) => v != null && typeof v !== 'string')) throw new Fail('INVALID_ARGS', 'as and org: strings');
  const as: string | undefined = asked?.trim() || undefined;
  const org: string | undefined = scope?.trim() || undefined;
  const [svc, verb] = [named.svc ?? '', named.verb ?? ''].map((n) => (typeof n === 'string' ? n.trim() : n));
  if ([svc, verb].some((n) => typeof n !== 'string' || (n !== '' && !/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,127}$/.test(n)))) {
    throw new Fail('INVALID_ARGS', 'svc and verb are names (letters, digits, . _ -)');
  }
  if (org !== undefined && (typeof org !== 'string' || !/^[A-Za-z0-9._-]{0,64}$/.test(org))) {
    throw new Fail('INVALID_ARGS', 'org: a slug (letters, digits, . _ -)');
  }
  if (args !== undefined && args !== null && (typeof args !== 'object' || Array.isArray(args))) {
    throw new Fail('INVALID_ARGS', 'args: an object');
  }
  if (!ACTIONS.includes(action)) throw new Fail('UNKNOWN_ACTION', `hanzo: no verb \`${action}\`. Verbs: ${ACTIONS.join(', ')}`);
  if (action === 'describe' && !svc) throw new Fail('INVALID_ARGS', 'Required: svc');
  if (action === 'call' && (!svc || !verb)) throw new Fail('INVALID_ARGS', 'Required: svc, verb');
  const input: Record<string, unknown> = { ...(args ?? {}) };
  if (action === 'call' && svc === 'iam' && Object.hasOwn(LOCAL, verb)) return identity(verb, input, as);

  const token = resolveHanzoToken(as);
  if (as && !token) throw new Fail('NOT_AUTHENTICATED', `no usable login for ${as}`);
  const who: Who = { token, org: org || process.env.HANZO_ORG?.trim() || '' };
  if (action === 'list') return list(who);
  if (action === 'describe') return describe(svc, verb, who);
  return call(svc, verb, input, who, ctx);
}

export const hanzoTool: Tool = {
  name: 'hanzo',
  description:
    'Hanzo Cloud. list: every svc. describe svc: its verbs; with verb: in and out schema. call svc verb args. Identity: call svc=iam verb=whoami|use.',
  inputSchema: {
    type: 'object',
    properties: {
      action: { type: 'string', enum: ACTIONS },
      svc: { type: 'string' },
      verb: { type: 'string' },
      args: { type: 'object', description: "The verb's input" },
      as: { type: 'string', description: 'Identity for this call: owner or owner/name' },
      org: { type: 'string', description: 'Org for this call (X-Org-Id)' },
    },
    required: ['action'],
  },
  handler: async (raw: any = {}, ctx: Ctx = {}): Promise<ToolResult> => {
    try {
      return { content: [{ type: 'text', text: JSON.stringify(await answer(raw, ctx)) }] };
    } catch (e) {
      const failure = { code: e instanceof Fail ? e.code : 'UPSTREAM', why: (e as Error).message };
      return { content: [{ type: 'text', text: JSON.stringify(failure) }], isError: true };
    }
  },
};
