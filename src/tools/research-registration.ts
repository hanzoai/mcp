/** Only Cloud research.clientRun fields may be sent during preregistration. */
import rules from '../../rust/schema/research-registration.json';

type Row = Record<string, unknown>;

function object(value: unknown): value is Row {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export const assignmentSchema = rules.assignment;
const taskId = new RegExp(assignmentSchema.properties.workflow_id.pattern);
const sensitive = new RegExp(rules.assignment_sensitive, 'i');

function hasAssignment(v: unknown): boolean {
  return object(v) && ('assignment' in v || (Array.isArray(v.runs) && v.runs.some(r => object(r) && 'assignment' in r)));
}

export function assignedPost(method: string, path: string, body: unknown): boolean {
  return method === 'POST' && path === '/v1/research/runs' && hasAssignment(body);
}

// Validate the selected scope before any non-run route or generated identifier.
export function assignedStart(args: Row): boolean {
  const inline = hasAssignment(args);
  if (!inline && !hasAssignment(args.body)) return false;
  if ((args.kind !== undefined && args.kind !== 'run') || (args.project !== undefined && args.project !== 'default'))
    throw new Error('A Tasks assignment is only valid on a run in the active default IAM project');
  if (args.body !== undefined && (inline || Object.keys(args).some(k => !rules.assignment_caller.includes(k))))
    throw new Error('Supply the run and its assignment together in one registration body');
  return true;
}

function safeName(value: unknown, kind: 'task' | 'model' | 'run'): value is string {
  if (typeof value !== 'string' || !value || value.length > 128 || value.includes('..') ||
      rules.assignment_reserved.includes(value.toLowerCase()) || sensitive.test(value)) return false;
  if (kind === 'task') return taskId.test(value);
  const parts = value.split('/');
  return (parts.length === 1 || (kind === 'model' && parts.length === 2 && !parts[0].includes('.'))) &&
    parts.every(s => /^[A-Za-z0-9][A-Za-z0-9._+-]*$/.test(s));
}

function validateAssignment(row: Row): void {
  const ref = row.assignment;
  const schema = assignmentSchema;
  if (!object(ref) || Object.keys(ref).length !== schema.required.length ||
      !schema.required.every(k => Object.prototype.hasOwnProperty.call(ref, k)) ||
      typeof ref.namespace !== 'string' || !schema.properties.namespace.enum.includes(ref.namespace) ||
      !safeName(ref.workflow_id, 'task') || !safeName(ref.execution_id, 'task') ||
      typeof ref.attempt !== 'number' || !Number.isSafeInteger(ref.attempt) ||
      ref.attempt < schema.properties.attempt.minimum || ref.attempt > schema.properties.attempt.maximum)
    throw new Error('Expected an exact Tasks namespace, workflow_id, execution_id and positive 32-bit attempt');
  const models = ['system', 'reader'].filter(k => k in row).map(k => row[k]);
  if (!safeName(row.id, 'run') || !models.length || models.some(v => !safeName(v, 'model') || v !== models[0]))
    throw new Error('Assignment requires an explicit run ID and a consistent workload system or reader');
}

function label(value: unknown, key: string): string | undefined {
  if (value === undefined) return;
  if (typeof value !== 'string') throw new Error('Invalid scientist ' + key);
  const name = value.trim();
  if (!name || /^(unknown|unattributed|none|null|default)$/i.test(name)) return;
  if (!/^[A-Za-z0-9._:/@+-]{1,128}$/.test(name)) throw new Error('Invalid scientist ' + key);
  return name;
}

export function declaredScientist(row: Row): Row | undefined {
  if (!object(row.scientist)) return;
  const out: Row = {};
  for (const key of rules.scientist) {
    try {
      const value = label(row.scientist[key], key);
      if (value) out[key] = value;
    } catch {
      // Invalid labels carry no usable evidence. Keep valid labels, never arbitrary fields.
    }
  }
  return Object.keys(out).length ? out : undefined;
}

function project(entry: unknown, caller: Row): Row {
  if (!object(entry) || Object.keys(entry).some(k => !rules.fields.includes(k)))
    throw new Error('Unsupported run field. IAM supplies by and Eval files measurements, timestamps and receipts.');
  for (const k of ['id', 'benchmark']) {
    const value = entry[k];
    if (typeof value !== 'string' || !value.trim()) throw new Error('Registration requires ' + k);
  }
  const row = { ...entry };
  if ('assignment' in row) validateAssignment(row);
  const scientist: Row = {};
  for (const declaration of [caller.scientist, entry.scientist]) {
    if (declaration === undefined) continue;
    if (!object(declaration) || Object.keys(declaration).some(k => !rules.scientist.includes(k)))
      throw new Error('Run scientist accepts only model, model_revision, harness and host');
    for (const [k, v] of Object.entries(declaration)) {
      const value = label(v, k);
      if (!value) continue;
      if (k in scientist && scientist[k] !== value) throw new Error('Conflicting scientist ' + k);
      scientist[k] = value;
    }
  }
  for (const [key, flat] of [['model', 'agent_model'], ['harness', 'agent_harness']]) {
    const direct = label(row[flat], key);
    delete row[flat];
    if (direct && scientist[key] && direct !== scientist[key]) throw new Error('Conflicting ' + flat + ' and scientist.' + key);
    const chosen = direct ?? scientist[key];
    if ('assignment' in row && chosen && caller[flat] !== undefined && label(caller[flat], key) !== chosen)
      throw new Error('Conflicting assignment declaration for ' + flat);
    const value = chosen ?? label(caller[flat], key);
    if (value) scientist[key] = row[flat] = value;
  }
  for (const k of ['mcp_client', 'experiment_group']) if (!(k in row) && caller[k] !== undefined) row[k] = caller[k];
  delete row.scientist;
  if (Object.keys(scientist).length) row.scientist = scientist;
  return row;
}

export function registration(args: Row): { runs: Row[] } {
  const assigned = assignedStart(args);
  const payload = args.body === undefined ? { ...args } : args.body;
  if (!object(payload)) throw new Error('Expected a run or runs envelope');
  if (assigned && args.body === undefined) delete payload.project;
  if (args.body === undefined)
    for (const key of ['action', 'kind', 'idempotency_key', 'scientist']) delete payload[key];
  if ('runs' in payload && Object.keys(payload).length !== 1) throw new Error('Only runs belongs in the registration envelope');
  const rows = 'runs' in payload ? payload.runs : [payload];
  if (!Array.isArray(rows) || !rows.length || rows.length > 20000) throw new Error('Expected 1 to 20000 runs');
  if (assigned && rows.length !== 1) throw new Error('Register one assigned run at a time');
  return { runs: rows.map(row => project(row, args)) };
}

export function acknowledged(row: unknown, request?: { runs: Row[] }): boolean {
  const count = (n: unknown): n is number => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0;
  if (!object(row) || typeof row.project !== 'string' || !count(row.recorded) || !count(row.canonical)) return false;
  return !hasAssignment(request) || (row.project === 'default' && row.assignment_count === 1 && row.recorded <= 1 && row.canonical > 0);
}
