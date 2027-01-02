/**
 * `jobs`: the work the agents of one organization share, on Hanzo Cloud's task queue.
 *
 * `jobs.json` is a copy of `schema/jobs.json`, which defines the tool and its limits;
 * rust/src/tools/jobs_tool.rs and the Python server do the same. A job is one task on a queue of
 * its own name, so a claim is for that job and the queue gives it to one. The lease is renewed
 * while the session works. Nothing is kept here.
 */

import * as crypto from 'node:crypto';
import { Tool, ToolResult } from '../types/index.js';
import { Lease, Peer, Refusal, cloud, envelope, seat, wellFormed, who } from './msg.js';
import schema from './jobs.json';

const LIMITS = schema.limits;
const QUEUE = schema.queue;
const ENDS = ['result', 'failed', 'back'] as const;

export type Request =
  | { kind: 'list' }
  | { kind: 'add'; job: Record<string, unknown> }
  | { kind: 'take'; id: string }
  | { kind: 'end'; id: string; end: (typeof ENDS)[number]; text: string };

const refuse = (why: string): never => {
  throw new Refusal('INVALID_ARGS', why);
};
const conflict = (why: string): never => {
  throw new Refusal('CONFLICT', why);
};

/** One request, parsed from the arguments. A call that is none of these cannot be made. Pure. */
export function parse(args: Record<string, unknown>): Request {
  const given = (key: string) => args[key] !== undefined && args[key] !== null;
  const text = (key: string, max: number): string => {
    const v = args[key];
    return typeof v === 'string' && v && Buffer.byteLength(v) <= max ? wellFormed(v) : refuse(`${key} must be 1 to ${max} bytes.`);
  };
  const ends = ENDS.filter(given);
  const take = args.take === true;
  const adds = ['title', 'goal', 'touches'].some(given);
  if (given('id')) {
    const id = text('id', 64);
    if (!/^[A-Za-z0-9][A-Za-z0-9_-]*$/.test(id)) refuse('that is not a job id.');
    if (take && !ends.length && !adds) return { kind: 'take', id };
    if (!take && ends.length === 1 && !adds) return { kind: 'end', id, end: ends[0], text: text(ends[0], LIMITS.text) };
    return refuse('with an id give exactly one of take, result, failed or back.');
  }
  if (take || ends.length) refuse('take, result, failed and back need an id.');
  if (!adds) return { kind: 'list' };
  if (!given('title')) refuse('a new job needs a title.');
  const job: Record<string, unknown> = { title: text('title', LIMITS.title) };
  if (given('goal')) job.goal = text('goal', LIMITS.text);
  if (given('touches')) {
    const all = args.touches;
    const fits = (t: unknown) => typeof t === 'string' && !!t && Buffer.byteLength(t) <= LIMITS.touch;
    if (!Array.isArray(all) || all.length > LIMITS.touches || !all.every(fits)) {
      refuse(`touches is at most ${LIMITS.touches} short names.`);
    }
    job.touches = (all as string[]).map(wellFormed);
  }
  return { kind: 'add', job };
}

export type State = 'open' | 'taken' | 'done' | 'failed' | 'canceled';
export interface Job {
  id: string; state: State; title: string; goal?: string; touches: string[];
  /** Who added it, who has it or ended it, when it was added, and what came of it. */
  from?: string; by?: string; at?: string; note?: string;
}

const ENDED: Record<string, State> = { COMPLETED: 'done', FAILED: 'failed', CANCELED: 'canceled' };

/** The job a task is. Its holder is the session whose card has it, else the person whose login
 *  took it. A lease that ran out holds nothing. Pure. */
export function view(task: any, peers: Peer[], now: number): Job {
  const { title = '', goal, touches = [], from } = task.input ?? {};
  const id = task.execution.workflowId;
  const status = String(task.status).replace('ACTIVITY_TASK_STATE_', '');
  const live = status === 'STARTED' && Date.parse(task.leaseExpiry ?? '') > now;
  const state = ENDED[status] ?? (live ? 'taken' : 'open');
  const by = state === 'taken' ? peers.find((p) => p.jobs.includes(id))?.id ?? task.identity : task.result?.by;
  return { id, state, title, goal, touches, from, by, at: task.startTime, note: task.result?.text ?? task.failureCause ?? task.lastBusyReason };
}

/** The taken job that touches something `job` touches, if any. Pure. */
export const clash = (job: Job, jobs: Job[]): Job | undefined =>
  jobs.find((j) => j.id !== job.id && j.state === 'taken' && j.touches.some((t) => job.touches.includes(t)));

interface Board { tasks: Map<string, any>; jobs: Job[]; peers: Peer[] }

/** Every job, as the queue and the directory have them now. */
async function board(): Promise<Board> {
  const tasks = new Map<string, any>();
  const all = async () => {
    for (let cursor = ''; ;) {
      const page = await cloud('GET', `${QUEUE}?pageSize=1000&cursor=${encodeURIComponent(cursor)}`);
      for (const t of page?.activities ?? []) if (t.type?.name === 'job') tasks.set(t.execution.workflowId, t);
      cursor = page?.nextCursor ?? '';
      if (!cursor) return;
    }
  };
  const [peers] = await Promise.all([who(), all()]);
  const now = Date.now();
  return { tasks, peers, jobs: [...tasks.values()].map((t) => view(t, peers, now)) };
}

const found = (b: Board, id: string): Job =>
  b.jobs.find((j) => j.id === id) ?? ((): never => { throw new Refusal('NOT_FOUND', `there is no job ${id}.`); })();

const leaseOf = ({ identity, leaseEpoch, leaseToken }: any): Lease => ({ identity, leaseEpoch, leaseToken });
const act = (id: string, verb: string, body: object) => cloud('POST', `${QUEUE}/${id}/${id}/${verb}`, body, true);

const ORDER: State[] = ['taken', 'open', 'failed', 'done', 'canceled'];

async function list(): Promise<{ jobs: Job[] }> {
  const { tasks, jobs } = await board();
  const recent = (j: Job) => j.state === 'open' || j.state === 'taken' || Date.now() - Date.parse(tasks.get(j.id).closeTime) < LIMITS.ended;
  const rank = (j: Job) => `${ORDER.indexOf(j.state)}${j.at}`;
  return { jobs: jobs.filter(recent).sort((a, b) => (rank(a) < rank(b) ? -1 : 1)) };
}

async function add(job: Record<string, unknown>): Promise<Job> {
  const from = await seat.join();
  const id = `job-${crypto.randomBytes(4).toString('hex')}`;
  const task = await cloud('POST', QUEUE, {
    activityId: id, runId: id, requestId: id, activityType: { name: 'job' }, taskQueue: id,
    heartbeatTimeout: `${LIMITS.lease}s`, input: { ...job, from },
  });
  return view(task, [], Date.now());
}

async function take(id: string): Promise<Job> {
  const me = await seat.join();
  const before = await board();
  const job = found(before, id);
  if (job.state !== 'open') conflict(job.state === 'taken' ? `${job.by} has it.` : `it is ${job.state}.`);
  const busy = (c: Job) => conflict(`${c.by} has ${c.id} (${c.title}), which touches ${c.touches.filter((t) => job.touches.includes(t)).join(', ')}.`);
  const other = clash(job, before.jobs);
  if (other) busy(other);
  const task = await cloud('POST', `${QUEUE}/claim`, { taskQueue: id, identity: me, leaseSeconds: LIMITS.lease }, true);
  if (!task) return conflict('someone took it just now.');
  const lease = leaseOf(task);
  try {
    await seat.has(id, lease);
    // Two that touch the same thing may be taken at one moment. Each then sees the other here,
    // and gives its own back: never both, at worst neither.
    const same = clash(job, (await board()).jobs);
    if (same) busy(same);
  } catch (e: any) {
    await act(id, 'release', { ...lease, reason: e.message }).catch(() => {});
    await seat.has(id).catch(() => {});
    throw e;
  }
  return { ...view(task, [], Date.now()), by: me };
}

async function end(id: string, how: (typeof ENDS)[number], text: string): Promise<Job> {
  const me = await seat.join();
  const now = await board();
  const job = found(now, id);
  if (job.state !== 'taken') conflict(`nobody has it; it is ${job.state}.`);
  if (job.by !== me && now.peers.some((p) => p.id === job.by)) conflict(`${job.by} has it.`);
  const lease = leaseOf(now.tasks.get(id));
  const task = how === 'result' ? await act(id, 'complete', { ...lease, result: { text, by: me } })
    : how === 'failed' ? await act(id, 'fail', { ...lease, cause: text })
      : await act(id, 'release', { ...lease, reason: text });
  await seat.has(id).catch(() => {});
  return view(task, [], Date.now());
}

function answer(args: Record<string, unknown>): Promise<unknown> {
  const request = parse(args);
  switch (request.kind) {
    case 'list':
      return list();
    case 'add':
      return add(request.job);
    case 'take':
      return take(request.id);
    case 'end':
      return end(request.id, request.end, request.text);
  }
}

export const jobsTool: Tool = {
  name: schema.name,
  description: schema.description,
  inputSchema: schema.inputSchema as Tool['inputSchema'],
  handler: (args: any): Promise<ToolResult> => envelope('jobs', async () => answer(args ?? {})),
};
