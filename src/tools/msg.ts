/**
 * `msg`: messages between the agents of one organization, through Hanzo Cloud.
 *
 * `msg.json` is a copy of `schema/msg.json`, which defines the tool, its limits and the four
 * operations it calls; rust/src/tools/msg_tool.rs and the Python server do the same. The
 * server knows who sends from the login, gives each session its id and drops the ones that are
 * gone. Locally there is only an outbox, for a message the cloud could not be reached for.
 *
 * A message is delivered, not fetched: `take` runs beside a tool call and what came goes first
 * on its result. It is acknowledged when a later call arrives, because a result that was
 * cancelled or cut off was never seen.
 */

import * as crypto from 'node:crypto';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { Tool, ToolResult } from '../types/index.js';
import { SignedOut, hanzoFetch, requireHanzoToken, resolveHanzoApiBase, applyHanzoOrgHeader } from './hanzo-auth.js';
import schema from './msg.json';

const LIMITS = schema.limits;
const TAKE_MS = 2000;
const SEND_MS = 10000;
const AWAY_MS = 60000;

export type Code = 'INVALID_ARGS' | 'SIGNED_OUT' | 'UPSTREAM' | 'UNREACHABLE';

/** Why an operation did not happen. `UNREACHABLE` is what a message waits out in the outbox. */
export class Refusal extends Error {
  constructor(readonly code: Code, message: string) {
    super(message);
  }
}

/** Text with each lone surrogate replaced, so that it is valid Unicode. */
export const wellFormed = (s: string) => s.replace(/\p{Surrogate}/gu, '\uFFFD');

/** The block for `messages`, with as many as fit its size (always one), the rest counted. Pure. */
export function block(messages: any[], more: number): { text: string; ids: string[] } | undefined {
  const carried: any[] = [];
  let size = 0;
  for (const m of messages) {
    size += Buffer.byteLength(JSON.stringify(m));
    if (carried.length && size > LIMITS.block) break;
    carried.push(m);
  }
  if (!carried.length) return undefined;
  const ids = carried.map((m) => m.messageId).filter((id): id is string => typeof id === 'string');
  const text = JSON.stringify({ msg: { notice: schema.notice, messages: carried, more: more + messages.length - carried.length } });
  return { text, ids };
}

/** Set the block as the first content block; the result's own blocks are not rewritten. */
export const putFirst = (result: ToolResult, text: string): ToolResult =>
  ({ ...result, content: [{ type: 'text', text }, ...result.content] });

async function cloud(method: 'GET' | 'POST', route: string, body: object | undefined, ms: number): Promise<any> {
  const auth = requireHanzoToken();
  if (!auth.ok) throw new Refusal('SIGNED_OUT', auth.error);
  const headers = applyHanzoOrgHeader({ Authorization: `Bearer ${auth.token}`, 'Content-Type': 'application/json' });
  let res: Response;
  let text: string;
  try {
    res = await hanzoFetch(`${resolveHanzoApiBase()}${route}`, {
      method, headers, body: body && JSON.stringify(body), signal: AbortSignal.timeout(ms),
    });
    text = await res.text();
  } catch (e: any) {
    if (e instanceof SignedOut) throw new Refusal('SIGNED_OUT', e.message);
    throw new Refusal('UNREACHABLE', `Hanzo Cloud could not be reached: ${e.message}.`);
  }
  if (res.status >= 500) throw new Refusal('UNREACHABLE', `Hanzo Cloud could not be reached: ${res.status}.`);
  if (!res.ok) throw new Refusal('UPSTREAM', `${res.status}: ${text.slice(0, 200)}`);
  try {
    return JSON.parse(text);
  } catch {
    throw new Refusal('UPSTREAM', `${res.status}: not JSON`);
  }
}

/** This process's session. */
export class Seat {
  private client?: string;
  private id?: string;
  /** Ids on results written out, to acknowledge when the next call arrives. */
  private shownIds = new Set<string>();
  /** Ids on results not yet written out. */
  private readonly sending = new Set<string>();
  private awayAt = 0;

  constructor(readonly outbox: string) {}

  /** A stdio client connected: this process has one reader, so it may have a mailbox. */
  connect(client: string): void {
    this.client = client.split('@')[0];
  }

  /** This session's id, entering the directory on the first ask. */
  async join(): Promise<string> {
    if (this.id) return this.id;
    if (this.client === undefined) throw new Refusal('UPSTREAM', 'msg works over stdio, where a mailbox has one reader.');
    const cwd = process.cwd();
    const kind = this.client || 'agent';
    const answer = await cloud('POST', '/v1/msg/join', { name: `${path.basename(cwd) || 'root'}-${kind}`, kind, cwd }, TAKE_MS);
    if (typeof answer.id !== 'string') throw new Refusal('UPSTREAM', 'the cloud gave this session no id.');
    return (this.id = answer.id as string);
  }

  /** A call arrived: what earlier results showed is now to be acknowledged. */
  arrived(): string[] {
    const ids = [...this.shownIds];
    this.shownIds = new Set();
    return ids;
  }

  /** `output` has been written out: the messages it carries were shown. */
  written(output: string): void {
    for (const id of this.sending) {
      if (output.includes(id)) {
        this.sending.delete(id);
        this.shownIds.add(id);
      }
    }
  }

  /** The messages waiting to be sent, oldest first. */
  private queued(): string[] {
    try {
      return fs.readdirSync(this.outbox).filter((f) => f.endsWith('.json')).sort();
    } catch {
      return [];
    }
  }

  private keep(id: string, record: object): void {
    fs.mkdirSync(this.outbox, { recursive: true, mode: 0o700 });
    fs.chmodSync(this.outbox, 0o700);
    const tmp = path.join(this.outbox, `.${id}`);
    fs.writeFileSync(tmp, JSON.stringify(record), { mode: 0o600 });
    fs.renameSync(tmp, path.join(this.outbox, `${id}.json`));
  }

  /** Send what waits in the outbox, oldest first, until the cloud is away. */
  private async flush(session: string): Promise<void> {
    for (const file of this.queued()) {
      const at = path.join(this.outbox, file);
      let record: object;
      try {
        record = JSON.parse(fs.readFileSync(at, 'utf-8'));
      } catch {
        continue;
      }
      try {
        await cloud('POST', '/v1/msg/send', { ...record, session }, SEND_MS);
      } catch (e: any) {
        if (e.code !== 'UPSTREAM') throw e;
        // Refused for good; keeping it would refuse it forever.
        console.error(`msg: dropped an unsent message: ${e.message}`);
      }
      fs.rmSync(at, { force: true });
    }
  }

  /** Acknowledge `ack` and fetch what waits. Never fails a tool call. */
  async take(ack: string[]): Promise<{ text: string; ids: string[] } | undefined> {
    const keep = () => ack.forEach((id) => this.shownIds.add(id));
    if (this.client === undefined || Date.now() - this.awayAt < AWAY_MS) {
      keep();
      return undefined;
    }
    try {
      const session = await this.join();
      await this.flush(session);
      const answer = await cloud('POST', '/v1/msg/take', { session, ack, bytes: LIMITS.block }, TAKE_MS);
      return block(Array.isArray(answer.messages) ? answer.messages : [], Number(answer.more) || 0);
    } catch (e: any) {
      if (e.code === 'UNREACHABLE') this.awayAt = Date.now();
      keep();
      return undefined;
    }
  }

  /** Run one tool call with its messages fetched beside it. */
  async answer(call: () => Promise<ToolResult>): Promise<ToolResult> {
    const [result, mail] = await Promise.all([call(), this.take(this.arrived())]);
    if (!mail) return result;
    mail.ids.forEach((id) => this.sending.add(id));
    return putFirst(result, mail.text);
  }

  private async act(args: Record<string, unknown>): Promise<unknown> {
    if (this.client === undefined) throw new Refusal('UPSTREAM', 'msg works over stdio, where a mailbox has one reader.');
    if (args.to === undefined && args.body === undefined) {
      const self = await this.join();
      return { ...(await cloud('GET', '/v1/msg/who', undefined, SEND_MS)), self };
    }
    const text = (key: 'to' | 'body'): string => {
      const v = args[key];
      if (typeof v === 'string' && v && Buffer.byteLength(v) <= LIMITS[key]) return wellFormed(v);
      throw new Refusal('INVALID_ARGS', `${key} must be 1 to ${LIMITS[key]} bytes.`);
    };
    const to = text('to');
    const record = { messageId: `${String(Date.now()).padStart(13, '0')}-${crypto.randomBytes(8).toString('hex')}`, to, body: text('body') };
    try {
      const session = await this.join();
      await this.flush(session);
      return await cloud('POST', '/v1/msg/send', { ...record, session }, SEND_MS);
    } catch (e: any) {
      if (e.code !== 'UNREACHABLE') throw e;
      if (this.queued().length >= LIMITS.outbox) throw new Refusal('UNREACHABLE', `${e.message} The outbox is full.`);
      this.keep(record.messageId, record);
      return { messageId: record.messageId, to, queued: true };
    }
  }

  /** One `msg` call, answered in the shared `{ok,data,error,meta}` envelope. */
  async call(args: Record<string, unknown>): Promise<ToolResult> {
    const meta = { tool: 'msg' };
    let body: object;
    try {
      body = { ok: true, data: await this.act(args), error: null, meta };
    } catch (e: any) {
      const code: Code = e instanceof Refusal ? e.code : 'UPSTREAM';
      body = { ok: false, data: null, error: { code, message: e.message }, meta };
    }
    return { content: [{ type: 'text', text: JSON.stringify(body) }] };
  }
}

export const seat = new Seat(path.join(os.homedir(), '.hanzo', 'msg', 'outbox'));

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
