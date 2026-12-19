/** One-shot workflow barrier. An event invalidates state, it never proves completion. */
import { setTimeout as delay } from 'node:timers/promises';
import { idOf, statusOf, summary } from './research-queue.js';

const terminal = new Set(['FAILED', 'COMPLETED', 'CANCELED', 'TIMED_OUT']);
const signals = new Set(['activity.failed', 'activity.completed', 'activity.canceled', 'activity.timed_out']);
const frameLimit = 256 * 1024;

export class WorkflowFrame {
  private pending = '';
  private event = '';
  private payload: string[] = [];
  private bytes = 0;
  private decoder = new TextDecoder();

  feed(chunk: Uint8Array, id: string, run: string): boolean {
    let wake = false;
    let start = 0;
    for (let offset = 0; offset < chunk.length; offset++) {
      if (++this.bytes > frameLimit) throw new Error('oversized workflow event');
      if (chunk[offset] !== 10) continue;
      const line = (this.pending + this.decoder.decode(chunk.subarray(start, offset))).replace(/\r$/, '');
      this.pending = '';
      start = offset + 1;
      if (!line) {
        if (signals.has(this.event)) {
          let msg;
          try { msg = JSON.parse(this.payload.join('\n')); } catch { msg = null; }
          wake ||= msg?.kind === this.event && msg.namespace === 'gpu-jobs'
            && msg.workflow_id === id && msg.run_id === run;
        }
        this.event = '';
        this.payload = [];
        this.bytes = 0;
      } else if (line.startsWith('event:')) {
        this.event = line.slice(6).trim();
      } else if (line.startsWith('data:')) {
        this.payload.push(line.slice(5).replace(/^ /, ''));
      }
    }
    this.pending += this.decoder.decode(chunk.subarray(start), { stream: true });
    return wake;
  }
}

type Open = (query: URLSearchParams, signal: AbortSignal) => Promise<Response>;
type Read = (run: string, signal: AbortSignal) => Promise<unknown>;

export async function waitForWorkflow(id: string, run: string | undefined, seconds: number, full: boolean,
  open: Open, read: Read) {
  const deadline = new AbortController();
  const alarm = setTimeout(() => deadline.abort(), seconds * 1000);
  let reads = 0, reconnections = 0, rapid = 0;
  let source = 'subscribed';
  try {
    for (;;) {
      deadline.signal.throwIfAborted();
      const channel = new AbortController();
      const stop = () => channel.abort();
      deadline.signal.addEventListener('abort', stop, { once: true });
      let opened = Date.now();
      try {
        const query = new URLSearchParams({
          namespace: 'gpu-jobs', view: 'signals', workflow_id: id, run_id: run ?? '',
        });
        // Subscribe before the first read so no racing completion is lost.
        const connect = setTimeout(stop, 8000);
        const stream = await open(query, channel.signal).finally(() => clearTimeout(connect));
        if (stream.status !== 200 || !stream.body ||
            stream.headers.get('content-type')?.split(';')[0].trim().toLowerCase() !== 'text/event-stream') {
          throw new Error('expected workflow event stream, HTTP ' + stream.status);
        }
        opened = Date.now();
        const reader = stream.body.getReader();
        try {
          const decoder = new WorkflowFrame();
          let check = true;
          for (;;) {
            if (check) {
              const row = await read(run ?? id, deadline.signal) as Record<string, any>;
              reads++;
              const current = row?.execution?.runId;
              if (idOf(row) !== id || !current || typeof current !== 'string' || (run && current !== run)) {
                throw new Error('workflow identity mismatch');
              }
              run = current;
              if (!statusOf(row)) throw new Error('activity has no status');
              if (terminal.has(statusOf(row))) {
                return { terminal: true, source, reads, reconnections, activity: full ? row : summary(row, Date.now(), false) };
              }
            }
            let data;
            try { data = await reader.read(); } catch { break; }
            if (data.done) break;
            check = decoder.feed(data.value, id, run!);
            if (check) source = 'event';
          }
        } finally {
          await reader.cancel().catch(() => {});
          reader.releaseLock();
        }
      } finally {
        deadline.signal.removeEventListener('abort', stop);
        stop();
      }
      deadline.signal.throwIfAborted();
      rapid = Date.now() - opened >= 30_000 ? 0 : rapid + 1;
      if (rapid > 3) throw new Error('workflow event stream disconnected repeatedly');
      reconnections++;
      await delay(250 << rapid, undefined, { signal: deadline.signal });
      source = 'reconnected';
    }
  } catch (error) {
    if (deadline.signal.aborted) return { terminal: false, source: 'deadline', id, run_id: run, reads, reconnections };
    throw error;
  } finally {
    clearTimeout(alarm);
  }
}
