/**
 * `msg`: messages between the agent sessions of one user on one computer.
 *
 * `msg.json` is a copy of `schema/msg.json`, which defines the tool, its limits and its files;
 * rust/src/tools/msg_tool.rs and the Python server read and write the same ones. The local
 * ZAP router forwards only to a node that is on it and hanzod has no message route, so
 * messages are files, behind `Store`.
 *
 * What each part does not know: `parseAddress` does not know who is running; `route` does not
 * know how a message is stored; `Message` does not know whether it was read; `Store` does not
 * know what a tool call or a task is.
 */

import * as crypto from 'node:crypto';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { Tool, ToolResult } from '../types/index.js';
import schema from './msg.json';

const LIMITS = schema.limits;
const pattern = (source: string) => {
  const re = new RegExp(source);
  return (s: unknown): s is string => typeof s === 'string' && re.test(s);
};
const isName = pattern(schema.patterns.name);
const isId = pattern(schema.patterns.id);
const isHost = pattern(schema.patterns.host);
const isTask = pattern(schema.patterns.task);
const isMessageId = pattern(schema.patterns.message);
const isTarget = (s: unknown): s is string => isName(s) || isId(s);
const isBody = (s: unknown): s is string =>
  typeof s === 'string' && s.length > 0 && Buffer.byteLength(s) <= LIMITS.body;

export type Code = 'INVALID_ARGS' | 'NOT_FOUND' | 'AMBIGUOUS' | 'FULL' | 'UNREACHABLE' | 'IO';

/** Why an operation did not happen: a code and one sentence. */
export class Refusal extends Error {
  constructor(readonly code: Code, message: string) {
    super(message);
  }
}

export type Address =
  | { kind: 'id'; id: string }
  | { kind: 'name'; name: string }
  | { kind: 'at'; name: string; host: string }
  | { kind: 'task'; key: string };

export function parseAddress(s: string): Address {
  if (isTask(s)) return { kind: 'task', key: s };
  const at = s.indexOf('@');
  if (at >= 0) {
    const name = s.slice(0, at), host = s.slice(at + 1);
    if (!isHost(host)) throw new Refusal('INVALID_ARGS', 'that is not a host name.');
    if (!isName(name)) throw new Refusal('INVALID_ARGS', 'that is not a session name.');
    return { kind: 'at', name, host };
  }
  if (isId(s)) return { kind: 'id', id: s };
  if (isName(s)) return { kind: 'name', name: s };
  throw new Refusal('INVALID_ARGS', 'that is not a session name.');
}

export type State = 'busy' | 'idle';
export type Mode = 'unknown';

/** One session in the directory. */
export interface Peer {
  readonly name: string;
  readonly id: string;
  readonly kind: string;
  readonly host: string;
  readonly pid: number;
  readonly cwd: string;
  readonly state: State;
  readonly since: number;
}

/** One message. It never changes once written. */
export interface Message {
  readonly id: string;
  readonly from: string;
  readonly to: string;
  readonly body: string;
  readonly time: number;
  readonly mode: Mode;
}

type Check<T> = (v: Record<string, unknown>) => v is Record<string, unknown> & T;

const isPeer = ((v) =>
  isName(v.name) && isId(v.id) && isName(v.kind) && typeof v.host === 'string' &&
  Number.isInteger(v.pid) && typeof v.cwd === 'string' && (v.state === 'busy' || v.state === 'idle') &&
  Number.isInteger(v.since)) as Check<Peer>;

/** The A2A 1.0 shape of a message, with one text part. */
export const toA2a = (m: Message) => ({
  messageId: m.id,
  role: 'ROLE_AGENT' as const,
  parts: [{ text: m.body }],
  metadata: { from: m.from, to: m.to, time: m.time, mode: m.mode },
});

const parseMessage = (v: Record<string, any>): Message | undefined => {
  const meta = v.metadata;
  const body = Array.isArray(v.parts) && v.parts.length === 1 ? v.parts[0]?.text : undefined;
  return isMessageId(v.messageId) && v.role === 'ROLE_AGENT' && isBody(body) && meta && isTarget(meta.from) &&
    isTarget(meta.to) && Number.isInteger(meta.time) && meta.mode === 'unknown'
    ? { id: v.messageId, from: meta.from, to: meta.to, body, time: meta.time, mode: meta.mode }
    : undefined;
};

/** A session as an A2A AgentCard. Pure. */
export const card = (peer: Peer) => ({
  name: peer.name,
  description: peer.cwd,
  version: schema.card.version,
  supportedInterfaces: [],
  capabilities: { extensions: [{ uri: schema.card.extension, params: peer }] },
  defaultInputModes: schema.card.modes,
  defaultOutputModes: schema.card.modes,
  skills: [],
});

/** The box a message goes in and the `to` it carries. Pure. */
export function route(address: Address, peers: readonly Peer[], known: readonly string[], host: string): { name: string; to: string } {
  if (address.kind === 'id') {
    const peer = peers.find((p) => p.id === address.id);
    if (!peer) throw new Refusal('NOT_FOUND', `no session has the id ${address.id}.`);
    return { name: peer.name, to: address.id };
  }
  if (address.kind === 'at' && address.host !== host) {
    throw new Refusal('UNREACHABLE', `${address.name}@${address.host} is on another machine, and only this one is reached today.`);
  }
  if (address.kind === 'task') {
    throw new Refusal('UNREACHABLE', `${address.key} is a task, and no task engine carries messages yet.`);
  }
  const { name } = address;
  const live = peers.filter((p) => p.name === name);
  if (live.length > 1) {
    const ids = live.map((p) => `${p.id} (${p.cwd})`).join(', ');
    throw new Refusal('AMBIGUOUS', `${live.length} sessions are named ${name}; send to an id: ${ids}.`);
  }
  if (live.length === 0 && !known.includes(name)) {
    throw new Refusal('NOT_FOUND', `no session was ever named ${name}; live: ${peers.map((p) => p.name).join(', ')}.`);
  }
  return { name, to: name };
}

/** Whether `me` is to receive a message found in the box of its name. */
export function visible(to: string, me: Peer, peers: readonly Peer[]): boolean {
  return to === me.name || to === me.id || (isId(to) && !peers.some((p) => p.id === to));
}

function slug(s: string, max: number): string {
  return s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-/, '').slice(0, max).replace(/-$/, '');
}

/** What kind of program an MCP client is, from `clientInfo.name`. */
export function kindOf(client: string): string {
  const c = client.split('@')[0].toLowerCase();
  const known = schema.kinds.find(([part]) => c.includes(part));
  return known ? known[1] : slug(c, 12) || 'agent';
}

/** A session's name: its folder, then its program. */
export const nameOf = (cwd: string, kind: string) => `${slug(path.basename(cwd), 32) || 'root'}-${kind}`;

const random = () => crypto.randomBytes(4).toString('hex');
const messageId = (time: number) => `${String(time).padStart(13, '0')}-${random()}`;

function alive(pid: number): boolean {
  if (pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (e: any) {
    return e.code !== 'ESRCH';
  }
}

/** A folder only its owner reads. One that is a symlink is refused. */
function secure(dir: string): void {
  try {
    fs.mkdirSync(dir, { mode: 0o700 });
  } catch (e: any) {
    if (e.code !== 'EEXIST') throw e;
  }
  if (!fs.lstatSync(dir).isDirectory()) throw new Refusal('IO', `the message store failed: ${dir} is not a folder.`);
  fs.chmodSync(dir, 0o700);
}

/** Write by create-then-rename, so a reader sees a whole record or none. */
function write(dir: string, file: string, record: object): void {
  const tmp = path.join(dir, `.${file}.${random()}`);
  fs.writeFileSync(tmp, JSON.stringify(record), { flag: 'wx', mode: 0o600 });
  fs.renameSync(tmp, path.join(dir, file));
}

const checked = <T>(check: Check<T>) => (v: Record<string, unknown>): T | undefined => (check(v) ? v : undefined);

/** A record, if the file is a plain file of sane size that parses. */
function read<T>(file: string, parse: (v: Record<string, any>) => T | undefined): T | undefined {
  try {
    const meta = fs.lstatSync(file);
    if (!meta.isFile() || meta.size > LIMITS.file) return undefined;
    const v = JSON.parse(fs.readFileSync(file, 'utf-8'));
    return v && typeof v === 'object' ? parse(v) : undefined;
  } catch {
    return undefined;
  }
}

function entries(dir: string): string[] {
  try {
    return fs.readdirSync(dir).sort();
  } catch {
    return [];
  }
}

/** The `.json` files of a folder, in name order. */
const records = (dir: string) => entries(dir).filter((f) => !f.startsWith('.') && f.endsWith('.json'));

const attempt = (effect: () => void): boolean => {
  try {
    effect();
    return true;
  } catch {
    return false;
  }
};

/** The directory and the boxes, as files under one root. */
export class Store {
  constructor(readonly root: string) {}

  private dir(...parts: string[]): string {
    fs.mkdirSync(path.dirname(this.root), { recursive: true });
    let dir = this.root;
    secure(dir);
    for (const part of parts) {
      dir = path.join(dir, part);
      secure(dir);
    }
    return dir;
  }

  /** Enter the directory, or rewrite this session's entry. */
  join(peer: Peer): void {
    this.dir('box', peer.name);
    write(this.dir('who'), `${peer.id}.json`, peer);
  }

  /** Every live session, by name then id. One that is gone is removed on the way. */
  who(): Peer[] {
    const peers: Peer[] = [];
    for (const file of records(path.join(this.root, 'who'))) {
      const peer = read(path.join(this.root, 'who', file), checked(isPeer));
      if (!peer) continue;
      if (alive(peer.pid)) peers.push(peer);
      else this.leave(peer);
    }
    const order = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
    return peers.sort((a, b) => order(a.name, b.name) || order(a.id, b.id));
  }

  /** Take a session out of the directory. */
  leave(peer: Peer): void {
    attempt(() => fs.unlinkSync(path.join(this.root, 'who', `${peer.id}.json`)));
  }

  /** Names that have had a box. */
  known(): string[] {
    return entries(path.join(this.root, 'box')).filter(isName);
  }

  put(name: string, message: Message): void {
    const dir = this.dir('box', name);
    if (records(dir).length >= LIMITS.unread) {
      throw new Refusal('FULL', `${name} has ${LIMITS.unread} unread messages already.`);
    }
    write(dir, `${message.id}.json`, toA2a(message));
    this.prune(path.join(dir, 'seen'));
  }

  /** Unread messages for `me`, oldest first, marked read as taken; `all` adds read ones. */
  take(me: Peer, all: boolean): Message[] {
    const peers = this.who();
    const dir = this.dir('box', me.name);
    const seen = this.dir('box', me.name, 'seen');
    const mine = (m: Message | undefined): m is Message => !!m && visible(m.to, me, peers);
    const out = all
      ? records(seen).map((f) => read(path.join(seen, f), parseMessage)).filter(mine).slice(-LIMITS.page)
      : [];
    let taken = 0;
    for (const file of records(dir)) {
      if (taken === LIMITS.page) break;
      const message = read(path.join(dir, file), parseMessage);
      // The rename decides which of two readers got it.
      if (mine(message) && attempt(() => fs.renameSync(path.join(dir, file), path.join(seen, file)))) {
        out.push(message);
        taken++;
      }
    }
    this.prune(seen);
    return out;
  }

  unread(me: Peer): number {
    const dir = path.join(this.root, 'box', me.name);
    const found = records(dir).map((f) => read(path.join(dir, f), parseMessage)).filter((m): m is Message => !!m);
    if (!found.length) return 0;
    const peers = this.who();
    return found.filter((m) => visible(m.to, me, peers)).length;
  }

  private prune(seen: string): void {
    const all = records(seen);
    const excess = all.length - LIMITS.seen;
    const oldest = Date.now() - LIMITS.age;
    all.forEach((file, i) => {
      if (i < excess || Number(file.split('-')[0]) < oldest) attempt(() => fs.unlinkSync(path.join(seen, file)));
    });
  }
}

/** This process's session: its entry in the directory and what it does with it. */
export class Seat {
  private me?: Peer;
  private calls = 0;

  constructor(readonly store: Store) {}

  /** Register this session, once. `client` is the MCP client's name. */
  join(client: string): Peer {
    if (this.me) return this.me;
    const cwd = process.cwd();
    const kind = kindOf(client);
    const peer: Peer = {
      name: nameOf(cwd, kind), id: random(), kind,
      host: slug(os.hostname().split('.')[0], 63) || 'localhost',
      pid: process.pid, cwd, state: 'idle', since: Date.now(),
    };
    this.store.join(peer);
    this.me = peer;
    return peer;
  }

  leave(): void {
    const me = this.me;
    this.me = undefined;
    if (me) attempt(() => this.store.leave(me));
  }

  private running(change: number): void {
    this.calls = Math.max(0, this.calls + change);
    const state: State = this.calls ? 'busy' : 'idle';
    if (this.me && this.me.state !== state) {
      this.me = { ...this.me, state };
      const me = this.me;
      // Presence is a hint; a failed write must not fail the call it describes.
      attempt(() => this.store.join(me));
    }
  }

  /** Run one tool call: busy while it runs, and its result says how many messages wait. */
  async answer(call: () => Promise<ToolResult>): Promise<ToolResult> {
    this.running(1);
    let result: ToolResult;
    try {
      result = await call();
    } finally {
      this.running(-1);
    }
    let unread = 0;
    attempt(() => { unread = this.me ? this.store.unread(this.me) : 0; });
    return stamp(result, unread);
  }

  private act(client: string, args: Record<string, unknown>): unknown {
    const text = (key: string) => (typeof args[key] === 'string' ? (args[key] as string) : undefined);
    const me = this.join(client);
    switch (text('action')) {
      case 'who': {
        const peers = this.store.who();
        const from = Number.parseInt(text('cursor') ?? '', 10) || 0;
        const next = from + LIMITS.page;
        return { self: me.id, who: peers.slice(from, next).map(card), ...(next < peers.length ? { cursor: String(next) } : {}) };
      }
      case 'send': {
        const address = parseAddress(text('to') ?? '');
        const body = text('body');
        if (!isBody(body)) throw new Refusal('INVALID_ARGS', `body must be 1 to ${LIMITS.body} bytes.`);
        const peers = this.store.who();
        const { name, to } = route(address, peers, this.store.known(), me.host);
        const shared = peers.some((p) => p.name === me.name && p.id !== me.id);
        const time = Date.now();
        const message: Message = {
          id: messageId(time), from: shared ? me.id : me.name, to, body, time, mode: 'unknown',
        };
        this.store.put(name, message);
        return { messageId: message.id, to: message.to, from: message.from };
      }
      case 'recv':
        return { messages: this.store.take(me, args.all === true).map((m) => {
          const a = toA2a(m);
          return { ...a, metadata: { ...a.metadata, notice: schema.notice } };
        }) };
      default:
        throw new Refusal('INVALID_ARGS', `msg: no verb \`${text('action') ?? ''}\`. Verbs: who, send, recv`);
    }
  }

  /** One `msg` call, answered in the shared `{ok,data,error,meta}` envelope. */
  call(client: string, args: Record<string, unknown>): ToolResult {
    const action = typeof args.action === 'string' ? args.action : '';
    const meta = { tool: 'msg', action };
    let body: object;
    try {
      body = { ok: true, data: this.act(client, args), error: null, meta };
    } catch (e: any) {
      const error = e instanceof Refusal
        ? { code: e.code, message: e.message }
        : { code: 'IO', message: `the message store failed: ${e.message}.` };
      body = { ok: false, data: null, error, meta };
    }
    return { content: [{ type: 'text', text: JSON.stringify(body) }] };
  }
}

/** Say in a finished result how many messages wait: in its `meta` object, else in a block of its own. */
export function stamp(result: ToolResult, unread: number): ToolResult {
  if (!unread) return result;
  const [first, ...rest] = result.content;
  try {
    const body = JSON.parse((first as { text: string }).text);
    // Only an envelope is rewritten: other JSON with a `meta` is someone's data.
    if (typeof body?.ok === 'boolean' && body.meta && typeof body.meta === 'object' && !Array.isArray(body.meta)) {
      body.meta.unread = unread;
      return { ...result, content: [{ ...first, text: JSON.stringify(body) }, ...rest] };
    }
  } catch {
    // Not an envelope.
  }
  return { ...result, content: [...result.content, { type: 'text', text: JSON.stringify({ meta: { unread } }) }] };
}

export const seat = new Seat(new Store(path.join(os.homedir(), '.hanzo', 'msg')));

/** The MCP client's name, from `initialize`; set by the server that heard it. */
let client = '';

/** Enter the directory when a client connects, and leave it with the process. */
export function connect(name: string | undefined): void {
  client = name ?? '';
  attempt(() => { seat.join(client); });
  process.once('exit', () => seat.leave());
}

export const msgTool: Tool = {
  name: schema.name,
  description: schema.description,
  inputSchema: schema.inputSchema as Tool['inputSchema'],
  handler: async (args: any) => seat.call(client, args),
};
