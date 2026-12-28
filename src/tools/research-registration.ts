/** Only Cloud research.clientRun fields may be sent during preregistration. */
import rules from '../../rust/schema/research-registration.json';

type Row = Record<string, unknown>;

function object(value: unknown): value is Row {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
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
    const value = direct ?? scientist[key] ?? label(caller[flat], key);
    if (value) scientist[key] = row[flat] = value;
  }
  for (const k of ['mcp_client', 'experiment_group']) if (!(k in row) && caller[k] !== undefined) row[k] = caller[k];
  delete row.scientist;
  if (Object.keys(scientist).length) row.scientist = scientist;
  return row;
}

export function registration(args: Row): { runs: Row[] } {
  const payload = args.body === undefined ? { ...args } : args.body;
  if (!object(payload)) throw new Error('Expected a run or runs envelope');
  if (args.body === undefined)
    for (const key of ['action', 'kind', 'idempotency_key', 'scientist']) delete payload[key];
  if ('runs' in payload && Object.keys(payload).length !== 1) throw new Error('Only runs belongs in the registration envelope');
  const rows = 'runs' in payload ? payload.runs : [payload];
  if (!Array.isArray(rows) || !rows.length || rows.length > 20000) throw new Error('Expected 1 to 20000 runs');
  return { runs: rows.map(row => project(row, args)) };
}

export function acknowledged(row: unknown): boolean {
  const count = (n: unknown) => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0;
  return object(row) && typeof row.project === 'string' && count(row.recorded) && count(row.canonical);
}
