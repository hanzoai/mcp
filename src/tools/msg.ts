/**
 * `msg`: messages between the agents of one organization, on Hanzo Cloud's bus (`/v1/mq`).
 *
 * `msg.json` is a copy of `schema/msg.json`, which defines the tool, its limits and its two
 * streams; rust/src/tools/msg_tool.rs and the Python server do the same. `here.<id>` is a
 * session's card: where it runs and which jobs it has. It is renewed while the session works,
 * and the bus drops it an hour after. `msg.<id>` and `msg.all` are messages. The bus keeps each
 * organization's streams apart; within one, `from` is what the sender said.
 *
 * A message is delivered, not fetched: a read runs beside a tool call and what came goes first
 * on its result. The place in the stream moves on once that result was written out, because a
 * result that was cancelled was never seen.
 */

import * as crypto from 'node:crypto';
import * as os from 'node:os';
import * as path from 'node:path';
import { Tool, ToolResult } from '../types/index.js';
import { SIGNED_OUT_TEXT, requireHanzoToken, resolveHanzoApiBase, applyHanzoOrgHeader } from './hanzo-auth.js';
import schema from './msg.json';

/** What a client puts in its model's system prompt: that it is not the only agent here. */
export const INSTRUCTIONS = schema.instructions;

const LIMITS = schema.limits;
const WAIT_MS = 10000;

export type Code = 'INVALID_ARGS' | 'SIGNED_OUT' | 'NOT_FOUND' | 'CONFLICT' | 'UPSTREAM' | 'UNREACHABLE';

/** Why an operation did not happen. */
export class Refusal extends Error {
  constructor(readonly code: Code, message: string) {
    super(message);
  }
}

/** Text with each lone surrogate replaced, so that it is valid Unicode. */
export const wellFormed = (s: string) => s.replace(/\p{Surrogate}/gu, '\uFFFD');

const random = (bytes: number) => crypto.randomBytes(bytes).toString('hex');

/** Set the block as the first content block; the result's own blocks are not rewritten. */
export const putFirst = (result: ToolResult, text: string): ToolResult =>
  ({ ...result, content: [{ type: 'text', text }, ...result.content] });

/** The login's token, kept until it expires rather than asked of the CLI on every request. */
let held: { token: string; until: number } | undefined;

/** When `token` stops being used: half a minute before its `exp`, or in a minute without one. */
function until(token: string): number {
  try {
    const exp = JSON.parse(Buffer.from(token.split('.')[1] ?? '', 'base64url').toString('utf8')).exp;
    if (typeof exp === 'number') return (exp - 30) * 1000;
  } catch {
    // Not a JWT.
  }
  return Date.now() + 60000;
}

async function request(method: 'GET' | 'POST', route: string, body?: object): Promise<any> {
  if (!held || Date.now() >= held.until) {
    const auth = requireHanzoToken();
    if (!auth.ok) throw new Refusal('SIGNED_OUT', auth.error);
    held = { token: auth.token, until: until(auth.token) };
  }
  const headers = applyHanzoOrgHeader({ Authorization: `Bearer ${held.token}`, 'Content-Type': 'application/json' });
  let res: Response;
  let text: string;
  try {
    res = await fetch(`${resolveHanzoApiBase()}${route}`, {
      method, headers, body: body && JSON.stringify(body), signal: AbortSignal.timeout(WAIT_MS),
    });
    text = await res.text();
  } catch (e: any) {
    throw new Refusal('UNREACHABLE', `Hanzo Cloud could not be reached: ${e.message}.`);
  }
  if (res.ok) {
    if (!text.trim()) return null;
    try {
      return JSON.parse(text);
    } catch {
      throw new Refusal('UPSTREAM', `${res.status}: not JSON`);
    }
  }
  const why = `${res.status}: ${text.slice(0, 200)}`;
  if (res.status === 401) {
    held = undefined;
    throw new Refusal('SIGNED_OUT', SIGNED_OUT_TEXT);
  }
  if (res.status === 404) throw new Refusal('NOT_FOUND', why);
  if (res.status === 409) throw new Refusal('CONFLICT', why);
  if (res.status >= 500) throw new Refusal('UNREACHABLE', `Hanzo Cloud could not be reached: ${res.status}.`);
  throw new Refusal('UPSTREAM', why);
}

/** One request to Hanzo Cloud, as the signed-in person. It is repeated once when the cloud does
 *  not answer, unless `once`: then a second one would not do the same as the first. */
export async function cloud(method: 'GET' | 'POST', route: string, body?: object, once = false): Promise<any> {
  try {
    return await request(method, route, body);
  } catch (e: any) {
    if (once || e.code !== 'UNREACHABLE') throw e;
    await new Promise((resolve) => setTimeout(resolve, 500));
    return request(method, route, body);
  }
}

type Stream = keyof typeof schema.streams;

/** One record of a stream: whom it is to, or whose card it is, and what it says. */
interface Entry { name: string; seq: number; at: string; data: any }

/** Make the streams. Making one that is there changes nothing. */
const make = () => Promise.all(Object.values(schema.streams).map((s) => cloud('POST', '/v1/mq/stream', s)));

/** Put a record on a stream. Its id makes a repeated one the same record. */
async function publish(stream: Stream, name: string, data: object): Promise<void> {
  const record = { subject: `${stream}.${name}`, data: JSON.stringify(data), headers: { 'Nats-Msg-Id': random(8) } };
  // The bus counts the headers too.
  const most = schema.streams[stream].max_msg_size - 256;
  if (Buffer.byteLength(record.data) > most) throw new Refusal('INVALID_ARGS', `that is more than ${most} bytes once encoded.`);
  if ((await cloud('POST', '/v1/mq/publish', record))?.stream) return;
  // Nothing keeps this subject yet.
  await make();
  if (!(await cloud('POST', '/v1/mq/publish', record))?.stream) throw new Refusal('UNREACHABLE', 'the bus did not keep it.');
}

/** One page of a stream from `seq` on, oldest first. */
async function read(stream: Stream, seq: number): Promise<Entry[]> {
  let found: any;
  try {
    found = await cloud('GET', `/v1/mq/stream/${stream}/message?next_by_subject=${stream}.*&seq=${seq}&limit=${LIMITS.page}`);
  } catch (e: any) {
    if (e.code !== 'NOT_FOUND') throw e;
    await make();
    return [];
  }
  return (found?.messages ?? []).map((m: any) => {
    let data: any;
    try {
      data = JSON.parse(Buffer.from(m.data, 'base64').toString('utf8'));
    } catch {
      // Not ours; it is passed over.
    }
    return { name: m.subject.slice(stream.length + 1), seq: m.sequence, at: m.timestamp, data: data ?? {} };
  });
}

/** A session that is here. */
export interface Peer { id: string; kind: string; host: string; cwd: string; jobs: string[]; seen: string }

/** The sessions that are here, the latest heard from first. */
export async function who(): Promise<Peer[]> {
  const peers = new Map<string, Peer>();
  for (let seq = 1, more = true; more;) {
    const page = await read('here', seq);
    for (const { name, at, data } of page) {
      const { kind = '', host = '', cwd = '', jobs = [] } = data;
      peers.set(name, { id: name, kind, host, cwd, jobs: Array.isArray(jobs) ? jobs : [], seen: at });
    }
    more = page.length === LIMITS.page;
    if (more) seq = page[page.length - 1].seq + 1;
  }
  return [...peers.values()].sort((a, b) => (a.seen < b.seen ? 1 : -1));
}

/** The one of `ids` that `to` names: itself, or the only one it is the start of. A person keeps
 *  one id and reads later, so a person need not be here. Pure. */
export function resolve(to: string, ids: string[]): string {
  if (to === 'all' || ids.includes(to) || /^person-[0-9a-f]{8}$/.test(to)) return to;
  const fits = ids.filter((id) => id.startsWith(to));
  if (fits.length === 1) return fits[0];
  if (fits.length) throw new Refusal('INVALID_ARGS', `${to} could be ${fits.join(', ')}.`);
  throw new Refusal('NOT_FOUND', `nobody here is called ${to}. Here: ${ids.join(', ') || 'nobody else'}.`);
}

/** What goes on one result: the block, the mark it is known by once written, and the place in
 *  the stream after the last message in it. */
export interface Mail { text: string; mark: string; next: number }

/** The block for `messages`, with as many as fit its size (always one) and the rest counted. Pure. */
export function block(messages: Entry[]): Mail | undefined {
  const carried: object[] = [];
  let size = 0;
  for (const { name, at, data } of messages) {
    const message = { from: data.from, ...(name === 'all' ? { to: name } : {}), body: data.body, at };
    size += Buffer.byteLength(JSON.stringify(message));
    if (carried.length && size > LIMITS.block) break;
    carried.push(message);
  }
  if (!carried.length) return undefined;
  const last = messages[carried.length - 1];
  const msg = { notice: schema.notice, messages: carried, more: messages.length - carried.length };
  return { text: JSON.stringify({ msg }), mark: last.at, next: last.seq + 1 };
}

/** A job's lease, as the queue gave it. */
export interface Lease { identity?: string; leaseEpoch?: number; leaseToken?: string }

/** This process's session. */
export class Seat {
  private client?: string;
  private id?: string;
  private joining?: Promise<string>;
  /** The place in the stream: everything before it was shown or was not for this session. */
  private next = 1;
  private askedAt = -Infinity;
  private asking?: Promise<void>;
  /** When the card and the leases were last renewed. */
  private renewedAt = -Infinity;
  /** Read and not yet on a result. */
  private messages: Entry[] = [];
  /** On results not yet written out: the place after each, by its mark. */
  private readonly sending = new Map<string, number>();
  /** The jobs this session has. */
  private readonly jobs = new Map<string, Lease>();

  constructor(private readonly every: number = LIMITS.every) {}

  /** A stdio client connected: this process has one reader, so messages can reach it. */
  connect(client: string): void {
    this.client = client.split('@')[0];
  }

  /** This session's id, entering the directory on the first ask. */
  join(): Promise<string> {
    return (this.joining ??= this.enter().catch((e) => {
      this.joining = undefined;
      throw e;
    }));
  }

  private async enter(): Promise<string> {
    if (this.client === undefined) throw new Refusal('UPSTREAM', 'msg and jobs work over stdio, where a session has one reader.');
    const name = `${path.basename(process.cwd()) || 'root'}-${this.client || 'agent'}`;
    const id = (this.id ??= `${name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 48)}-${random(2)}`);
    try {
      this.next = ((await cloud('GET', '/v1/mq/stream/msg')).state.last_seq ?? 0) + 1;
    } catch (e: any) {
      if (e.code !== 'NOT_FOUND') throw e;
      await make();
    }
    await this.card();
    this.renewedAt = Date.now();
    return id;
  }

  /** Say where this session is and what it has. The latest card counts; older ones are dropped. */
  private async card(): Promise<void> {
    const card = { kind: this.client || 'agent', host: os.hostname(), cwd: process.cwd(), jobs: [...this.jobs.keys()] };
    await publish('here', this.id!, card);
    await cloud('POST', '/v1/mq/stream/here/purge', { filter: `here.${this.id}`, keep: 1 }).catch(() => {});
  }

  /** Renew the leases of this session's jobs and its card. */
  private async renew(): Promise<void> {
    this.renewedAt = Date.now();
    for (const [id, lease] of this.jobs) {
      try {
        await cloud('POST', `/v1/flows/engine/activities/${id}/${id}/heartbeat`, lease);
      } catch (e: any) {
        // It ran out and the queue gave the job to another.
        if (e.code === 'CONFLICT' || e.code === 'NOT_FOUND') this.jobs.delete(id);
      }
    }
    await this.card();
  }

  /** This session has the job, or with no lease no longer has it, and its card says so. A card
   *  that could not be written is written again with the next ask. */
  async has(id: string, lease?: Lease): Promise<void> {
    if (lease) this.jobs.set(id, lease);
    else this.jobs.delete(id);
    try {
      await this.card();
    } catch (e) {
      this.renewedAt = -Infinity;
      throw e;
    }
  }

  /** `output` has been written out: the messages it carries were shown. */
  written(output: string): void {
    for (const [mark, next] of this.sending) {
      if (!output.includes(mark)) continue;
      this.sending.delete(mark);
      this.next = Math.max(this.next, next);
    }
  }

  /**
   * Read what came, if this tool call is to: at most once in `every` and not while some still
   * waits for a result, unless `now`. One read at a time.
   */
  ask(now = false): Promise<void> | undefined {
    if (this.client === undefined) return undefined;
    if (this.asking) return this.asking;
    if (!now && (this.messages.length || Date.now() - this.askedAt < this.every)) return undefined;
    this.askedAt = Date.now();
    this.asking = this.fetch().catch(() => {}).finally(() => { this.asking = undefined; });
    return this.asking;
  }

  private async fetch(): Promise<void> {
    const id = await this.join();
    if (Date.now() - this.renewedAt > LIMITS.card) await this.renew();
    for (let more = true; more;) {
      const from = this.next;
      const page = await read('msg', from);
      // What this read from there was shown meanwhile.
      if (this.next !== from) continue;
      const mine = page.filter((m) => (m.name === id || m.name === 'all') && m.data.from !== id && typeof m.data.body === 'string');
      if (mine.length) {
        this.messages = mine;
        return;
      }
      if (page.length) this.next = page[page.length - 1].seq + 1;
      more = page.length === LIMITS.page;
    }
  }

  /** Run one tool call; put what has arrived by the time it is done first on its result. */
  async answer(call: () => Promise<ToolResult>): Promise<ToolResult> {
    void this.ask();
    const result = await call();
    const mail = block(this.messages);
    this.messages = [];
    if (!mail) return result;
    this.sending.set(mail.mark, mail.next);
    return putFirst(result, mail.text);
  }

  private async act(args: Record<string, unknown>): Promise<unknown> {
    const given = (key: string) => args[key] !== undefined && args[key] !== null;
    if (!given('to') && !given('body')) {
      const self = await this.join();
      const [here] = await Promise.all([who(), this.ask(true)]);
      return { self, who: here };
    }
    const text = (key: 'to' | 'body'): string => {
      const v = args[key];
      if (typeof v === 'string' && v && Buffer.byteLength(v) <= LIMITS[key]) return wellFormed(v);
      throw new Refusal('INVALID_ARGS', `${key} must be 1 to ${LIMITS[key]} bytes.`);
    };
    const [name, body] = [text('to'), text('body')];
    const from = await this.join();
    const to = resolve(name, (await who()).map((p) => p.id).filter((id) => id !== from));
    await publish('msg', to, { from, body });
    return { from, to };
  }

  /** One `msg` call, answered in the shared `{ok,data,error,meta}` envelope. */
  call(args: Record<string, unknown>): Promise<ToolResult> {
    return envelope('msg', () => this.act(args));
  }
}

/** What `act` answers, or why it did not, in the envelope every tool shares. */
export async function envelope(tool: string, act: () => Promise<unknown>): Promise<ToolResult> {
  let body: object;
  try {
    body = { ok: true, data: await act(), error: null, meta: { tool } };
  } catch (e: any) {
    const code: Code = e instanceof Refusal ? e.code : 'UPSTREAM';
    body = { ok: false, data: null, error: { code, message: e.message }, meta: { tool } };
  }
  return { content: [{ type: 'text', text: JSON.stringify(body) }] };
}

export const seat = new Seat();

/** A stdio server's start: learn from the transport when a result has gone out, and enter the
 *  directory when the client connects. */
export function connect(
  server: { oninitialized?: () => void; getClientVersion(): { name: string } | undefined },
  transport: { send: (...args: any[]) => Promise<void> },
): void {
  const send = transport.send.bind(transport);
  transport.send = async (...args: any[]) => {
    await send(...args);
    process.stdout.write('', () => seat.written(JSON.stringify(args[0])));
  };
  server.oninitialized = () => {
    seat.connect(server.getClientVersion()?.name ?? '');
    void seat.join().catch(() => {});
  };
}

export const msgTool: Tool = {
  name: schema.name,
  description: schema.description,
  inputSchema: schema.inputSchema as Tool['inputSchema'],
  handler: async (args: any) => seat.call(args ?? {}),
};
