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
import { SIGNED_OUT_TEXT, requireHanzoToken, resolveHanzoApiBase, applyHanzoOrgHeader } from './hanzo-auth.js';
import schema from './msg.json';

const LIMITS = schema.limits;
const WAIT_MS = 10000;

export type Code = 'INVALID_ARGS' | 'SIGNED_OUT' | 'UPSTREAM' | 'UNREACHABLE';

/** Why an operation did not happen. `UNREACHABLE` is what a message waits out in the outbox. */
export class Refusal extends Error {
  constructor(readonly code: Code, message: string) {
    super(message);
  }
}

/** Text with each lone surrogate replaced, so that it is valid Unicode. */
export const wellFormed = (s: string) => s.replace(/\p{Surrogate}/gu, '\uFFFD');

/** What goes on one result: the block, the ids of the messages in it, and the refusals it reports. */
export interface Mail { text: string; ids: string[]; failed: object[] }

/** The block for `messages`, with as many as fit its size (always one), the rest counted, and
 *  for `failed`, the queued messages the cloud refused. Pure. */
export function block(messages: any[], more: number, failed: object[] = []): Mail | undefined {
  const carried: any[] = [];
  let size = 0;
  for (const m of messages) {
    size += Buffer.byteLength(JSON.stringify(m));
    if (carried.length && size > LIMITS.block) break;
    carried.push(m);
  }
  if (!carried.length && !failed.length) return undefined;
  const ids = carried.map((m) => m.messageId).filter((id): id is string => typeof id === 'string');
  const body = { notice: schema.notice, messages: carried, more: more + messages.length - carried.length };
  return { text: JSON.stringify({ msg: failed.length ? { ...body, failed } : body }), ids, failed };
}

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

/** One request to Hanzo Cloud, as the signed-in person. */
export async function cloud(method: 'GET' | 'POST', route: string, body?: object): Promise<any> {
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
  if (res.status === 401) {
    held = undefined;
    throw new Refusal('SIGNED_OUT', SIGNED_OUT_TEXT);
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
  private askedAt = -Infinity;
  private asking?: Promise<void>;
  /** Fetched and not yet on a result. */
  private messages: any[] = [];
  private more = 0;
  private failed: object[] = [];

  constructor(private readonly root: string, private readonly every: number = LIMITS.every) {}

  /** The outbox of this session's name, so that a restart finds what it queued. */
  private get outbox(): string {
    const name = `${path.basename(process.cwd())}-${this.client ?? ''}`.toLowerCase().replace(/[^a-z0-9]/g, '-').slice(0, 64);
    return path.join(this.root, name);
  }

  get session(): string | undefined {
    return this.id;
  }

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
    const answer = await cloud('POST', '/v1/msg/join', { name: `${path.basename(cwd) || 'root'}-${kind}`, kind, cwd });
    if (typeof answer.id !== 'string') throw new Refusal('UPSTREAM', 'the cloud gave this session no id.');
    return (this.id = answer.id as string);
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
        await cloud('POST', '/v1/msg/send', { ...record, session });
      } catch (e: any) {
        if (e.code !== 'UPSTREAM') throw e;
        const { messageId, to } = record as { messageId?: string; to?: string };
        this.failed.push({ messageId, to, error: e.message });
      }
      fs.rmSync(at, { force: true });
    }
  }

  /**
   * Ask for messages if this tool call is to: at most once in `every`, one ask at a time, and
   * none while some still wait for a result. Nothing waits for the answer.
   */
  ask(): Promise<void> | undefined {
    if (this.client === undefined || this.asking || this.messages.length || Date.now() - this.askedAt < this.every) {
      return undefined;
    }
    this.askedAt = Date.now();
    const ack = [...this.shownIds];
    this.shownIds = new Set();
    this.asking = (async () => {
      try {
        const session = await this.join();
        await this.flush(session);
        const answer = await cloud('POST', '/v1/msg/take', { session, ack, bytes: LIMITS.block });
        this.messages = Array.isArray(answer.messages) ? answer.messages : [];
        this.more = Number(answer.more) || 0;
      } catch {
        ack.forEach((id) => this.shownIds.add(id));
      } finally {
        this.asking = undefined;
      }
    })();
    return this.asking;
  }

  /** What has arrived, for the result at hand. What does not fit is given again by the cloud. */
  carry(): Mail | undefined {
    const mail = block(this.messages, this.more, this.failed);
    this.messages = [];
    this.more = 0;
    this.failed = [];
    return mail;
  }

  /** Run one tool call; put what has arrived by the time it is done first on its result. */
  async answer(call: () => Promise<ToolResult>): Promise<ToolResult> {
    void this.ask();
    const result = await call();
    const mail = this.carry();
    if (!mail) return result;
    mail.ids.forEach((id) => this.sending.add(id));
    return putFirst(result, mail.text);
  }

  private async act(args: Record<string, unknown>): Promise<unknown> {
    if (this.client === undefined) throw new Refusal('UPSTREAM', 'msg works over stdio, where a mailbox has one reader.');
    if (args.to === undefined && args.body === undefined) {
      const self = await this.join();
      return { ...(await cloud('GET', '/v1/msg/who')), self };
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
      return await cloud('POST', '/v1/msg/send', { ...record, session });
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
