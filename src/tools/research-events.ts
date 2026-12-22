/**
 * Keep the stream parser, time budget and all job decisions in Rust. The
 * TypeScript MCP only projects validated fields into the research envelope.
 */
import { execFile } from 'node:child_process';
import { isAbsolute } from 'node:path';
import { requireHanzoToken } from './hanzo-auth.js';

type Outcome = { ok: true; data: Record<string, unknown> } |
  { ok: false; code: string; message: string };

const failure = (code: string, message: string): Outcome => ({ ok: false, code, message });
const allowed = new Set(['action', 'id', 'run_id', 'runId', 'namespace', 'wait_ms']);
const known = new Set([
  'INVALID_ARGS', 'NO_API_KEY', 'ACCESS_DENIED', 'NOT_FOUND', 'BAD_CONTENT_TYPE',
  'INVALID_STREAM', 'INVALID_ACTIVITY', 'UPSTREAM', 'STREAM_GAP', 'WAIT_TIMEOUT',
  'UNCONFIRMED_EVENT',
]);

export function eventReceipt(raw: string, args: Record<string, unknown>): Outcome {
  const invalid = failure('NATIVE_RESPONSE', 'Expected an exact native job receipt. Job state unknown.');
  try {
    const result = JSON.parse(raw);
    if (result.isError || typeof result.content?.[0]?.text !== 'string') return invalid;
    const { ok, meta, error, data } = JSON.parse(result.content[0].text);
    if (meta?.tool !== 'research' || meta.action !== 'events') return invalid;
    if (ok === false && known.has(error?.code)) {
      const phase = ['validate', 'credential', 'subscribe', 'initial', 'listening', 'confirmation'].includes(meta.phase)
        ? ' Phase ' + meta.phase + '.' : '';
      const observation = ['STARTED', 'SCHEDULED'].includes(meta.last_observed)
        ? ' Last observed ' + meta.last_observed + '.' : '';
      return failure(error.code, 'Job state unknown.' + phase + observation);
    }
    if (ok !== true || data?.terminal !== true || data.id !== args.id ||
        data.run_id !== (args.run_id ?? args.runId ?? args.id) ||
        data.namespace !== (args.namespace ?? 'runs') ||
        !['FAILED', 'CANCELED', 'COMPLETED'].includes(data.status) ||
        !['initial', 'event_confirmed'].includes(data.source)) return invalid;
    const { id, run_id, namespace, status, source } = data;
    return { ok: true, data: { id, run_id, namespace, status, source, terminal: true } };
  } catch {
    return invalid;
  }
}

export async function jobEvents(base: string, args: Record<string, unknown>): Promise<Outcome> {
  const bin = process.env.HANZO_MCP_NATIVE;
  if (!bin || !isAbsolute(bin)) {
    return failure('NATIVE_REQUIRED', 'Serve the Rust hanzo-mcp or configure an absolute HANZO_MCP_NATIVE path for events.');
  }
  const ms = args.wait_ms ?? 25000;
  if (Object.keys(args).some(k => !allowed.has(k)) || typeof args.id !== 'string' ||
      typeof ms !== 'number' || !Number.isInteger(ms) || ms < 1 || ms > 43200000) {
    return failure('INVALID_ARGS', 'Specify one activity id, optional run_id, namespace and wait_ms.');
  }
  const body = JSON.stringify({ ...args, action: 'events' });
  if (Buffer.byteLength(body) > 4096) return failure('INVALID_ARGS', 'Job reference too long.');
  // Hand off a file path or a resolved credential, never both. No bearer on argv.
  const env: NodeJS.ProcessEnv = { HANZO_API_BASE: base, HANZO_ORG: process.env.HANZO_ORG };
  if (process.platform === 'win32') env.SystemRoot = process.env.SystemRoot;
  if (process.env.HANZO_API_KEY_FILE !== undefined) {
    env.HANZO_API_KEY_FILE = process.env.HANZO_API_KEY_FILE;
  } else {
    const auth = requireHanzoToken();
    if (!auth.ok) return failure('NO_API_KEY', 'Sign in to Hanzo to receive job events.');
    env.HANZO_API_KEY = auth.token;
  }
  return new Promise(resolve => {
    const failed = failure('NATIVE_FAILED', 'Native wait unavailable. Job state unknown.');
    const child = execFile(bin, ['call', 'research'], {
      env, timeout: ms + 3000, killSignal: 'SIGKILL', encoding: 'utf8', maxBuffer: 16384,
    }, (err, out) => {
      // The native call returns its typed cloud error on stdout and exits 1.
      // A failed process can never produce a successful observation.
      if (err && (err.code !== 1 || err.killed || err.signal)) return resolve(failed);
      const result = eventReceipt(out, args);
      resolve(err && (result.ok || !known.has(result.code)) ? failed : result);
    });
    if (!child.stdin) {
      child.kill();
      resolve(failed);
      return;
    }
    child.stdin.on('error', () => resolve(failed));
    child.stdin.end(body);
  });
}
