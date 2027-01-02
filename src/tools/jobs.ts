/**
 * `jobs`: the work the people and agents of one organization share, on Hanzo Cloud.
 *
 * `jobs.json` is a copy of `schema/jobs.json`, which defines the tool, its limits and the
 * operations it calls; rust/src/tools/jobs_tool.rs and the Python server do the same. Who
 * holds what is the server's to decide: nothing is kept or queued here.
 */

import { Tool, ToolResult } from '../types/index.js';
import { Refusal, cloud, seat, wellFormed } from './msg.js';
import schema from './jobs.json';

const LIMITS = schema.limits;
const ID = new RegExp(schema.patterns.id);
const ENDS = ['result', 'failed', 'back'] as const;

export type Request =
  | { kind: 'list' }
  | { kind: 'add'; job: Record<string, unknown> }
  | { kind: 'take'; id: string }
  | { kind: 'done'; id: string; end: (typeof ENDS)[number]; text: string };

const refuse = (why: string): never => {
  throw new Refusal('INVALID_ARGS', why);
};

/** One request, parsed from the arguments. A call that is none of these cannot be made. */
export function parse(args: Record<string, unknown>): Request {
  const given = (key: string) => args[key] !== undefined && args[key] !== null;
  const text = (key: string, max: number): string => {
    const v = args[key];
    return typeof v === 'string' && v && Buffer.byteLength(v) <= max ? wellFormed(v) : refuse(`${key} must be 1 to ${max} bytes.`);
  };
  const ends = ENDS.filter(given);
  const take = args.take === true;
  const adds = ['title', 'goal', 'touches', 'to'].some(given);
  if (given('id')) {
    const id = text('id', 64);
    if (!ID.test(id)) refuse('that is not a job id.');
    if (take && !ends.length && !adds) return { kind: 'take', id };
    if (!take && ends.length === 1 && !adds) return { kind: 'done', id, end: ends[0], text: text(ends[0], LIMITS.text) };
    return refuse('with an id give exactly one of take, result, failed or back.');
  }
  if (take || ends.length) refuse('take, result, failed and back need an id.');
  if (!adds) return { kind: 'list' };
  if (!given('title')) refuse('a new job needs a title.');
  const job: Record<string, unknown> = { title: text('title', LIMITS.title) };
  if (given('goal')) job.goal = text('goal', LIMITS.text);
  if (given('to')) job.to = text('to', 128);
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

function act(request: Request): Promise<unknown> {
  switch (request.kind) {
    case 'list':
      return cloud('GET', '/v1/jobs');
    case 'add':
      return cloud('POST', '/v1/jobs', request.job);
    case 'take':
      return cloud('POST', `/v1/jobs/${request.id}/take`, { session: seat.session });
    case 'done':
      return cloud('POST', `/v1/jobs/${request.id}/done`, { session: seat.session, [request.end]: request.text });
  }
}

export const jobsTool: Tool = {
  name: schema.name,
  description: schema.description,
  inputSchema: schema.inputSchema as Tool['inputSchema'],
  handler: async (args: any): Promise<ToolResult> => {
    const meta = { tool: 'jobs' };
    let body: object;
    try {
      body = { ok: true, data: await act(parse(args ?? {})), error: null, meta };
    } catch (e: any) {
      const code = e instanceof Refusal ? e.code : 'UPSTREAM';
      body = { ok: false, data: null, error: { code, message: e.message }, meta };
    }
    return { content: [{ type: 'text', text: JSON.stringify(body) }] };
  },
};
