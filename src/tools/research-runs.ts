/** Canonical Science Ledger pagination. The caller owns Hanzo IAM and transport. */
import { declaredScientist } from './research-registration.js';

const MAX_PAGE_SIZE = 200;
const MAX_PAGES = 50;
const FIELDS = [
  'id', 'project', 'study', 'benchmark', 'system', 'version', 'kind',
  'agent_model', 'agent_harness', 'mcp_client', 'experiment_group',
  'when', 'ended', 'completion', 'checkpoint_sha256', 'receipt_sha256',
];
type Row = Record<string, unknown>;

export class ScienceListingError extends Error {
  constructor(readonly code: 'INVALID_ARGS' | 'INCOMPLETE', message: string) {
    super(message);
  }
}

function record(value: unknown): value is Row {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function nonempty(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0;
}

function invalid(message: string): never {
  throw new ScienceListingError('INVALID_ARGS', message);
}

function incomplete(message: string): never {
  throw new ScienceListingError('INCOMPLETE', message);
}

function positive(value: unknown, max: number, name: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1 || value > max) {
    invalid(name + ' must be 1–' + max);
  }
  return value;
}

function attribution(row: Row): Row {
  const result = Object.fromEntries(FIELDS.filter(field => nonempty(row[field])).map(field => [field, row[field]]));
  const scientist = declaredScientist(row);
  if (scientist) result.scientist = scientist;
  return result;
}

export async function listScienceRuns(args: Row, fetchPage: (query: string) => Promise<unknown>): Promise<Row> {
  const pageSize = positive(args.page_size ?? args.pageSize ?? MAX_PAGE_SIZE, MAX_PAGE_SIZE, 'page_size');
  const limit = positive(args.limit ?? args.page_size ?? args.pageSize ?? 100, pageSize * MAX_PAGES, 'limit');
  if (args.study !== undefined && args.study_id !== undefined && args.study !== args.study_id) {
    invalid('study and study_id must agree');
  }
  const params = new URLSearchParams();
  for (const name of [
    'id', 'project', 'key', 'study', 'benchmark', 'system', 'candidate', 'completion', 'category', 'metric',
    'agent_model', 'agent_harness', 'mcp_client', 'experiment_group', 'since', 'until',
  ]) {
    const value = name === 'study' ? args.study ?? args.study_id : args[name];
    if (value === undefined) continue;
    if (!nonempty(value)) invalid(name + ' must be non-empty text');
    params.set(name, value.trim());
  }
  if (args.view === 'summary') params.set('view', 'summary');
  else if (args.view !== undefined && args.view !== 'attribution') invalid('view must be summary or attribution');

  let cursor = args.cursor;
  const cursors = new Set<string>();
  const ids = new Set<string>();
  let total: number | undefined;
  const data: Row[] = [];
  for (let page = 0; page < MAX_PAGES; page++) {
    const count = Math.min(pageSize, limit - data.length);
    params.set('limit', String(count));
    if (cursor !== undefined) {
      if (!nonempty(cursor)) invalid('cursor must be non-empty text');
      if (cursors.has(cursor)) incomplete('repeated Science cursor');
      cursors.add(cursor);
      params.set('cursor', cursor);
    }
    const reply = await fetchPage(params.toString());
    if (!record(reply) || !Array.isArray(reply.data) || typeof reply.total !== 'number' ||
        !Number.isSafeInteger(reply.total) || reply.total < 0) incomplete('missing Science run data or total');
    if (total !== undefined && total !== reply.total) incomplete('listing changed while paging. Retry the query.');
    total = reply.total;
    cursor = reply.next;
    if (cursor !== undefined && (!nonempty(cursor) || cursors.has(cursor))) incomplete('invalid or repeated Science cursor');
    if (reply.data.length > count || (!reply.data.length && cursor !== undefined)) incomplete('invalid Science page size');
    for (const row of reply.data) {
      if (!record(row) || !nonempty(row.id)) incomplete('missing run ID');
      const id = JSON.stringify([row.project ?? '', row.id]);
      if (ids.has(id)) incomplete('duplicate Science run while paging');
      ids.add(id);
      data.push(args.view === 'attribution' ? attribution(row) : row);
    }
    if (data.length > total || (cursor === undefined && args.cursor === undefined && data.length !== total)) {
      incomplete('inconsistent Science total or missing cursor');
    }
    if (cursor === undefined || data.length === limit) {
      if (args.view === 'attribution') return cursor === undefined ? { data, total } : { data, total, next: cursor };
      return { ...reply, data };
    }
  }
  incomplete('Science page cap reached. Narrow the project or time range.');
}
