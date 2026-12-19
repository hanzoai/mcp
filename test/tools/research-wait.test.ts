import { describe, expect, test } from '@jest/globals';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { WorkflowFrame, waitForWorkflow } from '../../src/tools/research-wait.js';
import { researchTool } from '../../src/tools/research.js';

const bytes = (s: string) => new TextEncoder().encode(s);
const evt = (id = 'job', run = 'attempt') =>
  'event: activity.completed\r\ndata: {"namespace":"gpu-jobs","kind":"activity.completed",\r\n' +
  'data: "workflow_id":"' + id + '","run_id":"' + run + '"}\r\n\r\n';
const row = (status: string) => ({
  status: 'ACTIVITY_TASK_STATE_' + status,
  execution: { workflowId: 'job', runId: 'attempt' },
  input: { command: 'sensitive' },
});

describe('single job event barrier', () => {
  test('splits, coalescing, comments, forged and unrelated frames', () => {
    const d = new WorkflowFrame();
    const unwanted = ': heartbeat\r\n\r\n' + evt('another') + evt('job', 'other') +
      evt().replace('gpu-jobs', 'fleet') + evt().replace('event: activity.completed', 'event: activity.failed');
    for (const b of bytes(unwanted)) expect(d.feed(Uint8Array.of(b), 'job', 'attempt')).toBe(false);
    let hits = 0;
    for (const b of bytes(evt())) if (d.feed(Uint8Array.of(b), 'job', 'attempt')) hits++;
    expect(hits).toBe(1);
    expect(d.feed(bytes(evt() + evt()), 'job', 'attempt')).toBe(true);
    expect(() => d.feed(bytes('x'.repeat(262145)), 'job', 'attempt')).toThrow(/oversized/);
  });

  test('resubscribe before the reconciliation read and trust the final state only', async () => {
    const order: string[] = [];
    let n = 0;
    const result = await waitForWorkflow('job', undefined, 5, false, async (qs) => {
      order.push('subscribe-' + qs.get('run_id'));
      return new Response(': heartbeat\n\n', { headers: { 'content-type': 'text/event-stream' } });
    }, async () => {
      order.push('read');
      return row(++n === 1 ? 'STARTED' : 'FAILED');
    });
    expect(order).toEqual(['subscribe-', 'read', 'subscribe-attempt', 'read']);
    expect(result).toMatchObject({ source: 'reconnected', terminal: true, reads: 2, reconnections: 1 });
    expect(JSON.stringify(result)).not.toContain('sensitive');
  });

  test('incorrect stream types, foreign identities and unknown state fail closed', async () => {
    const eventStream = async () => new Response('', { headers: { 'content-type': 'text/event-stream' } });
    await expect(waitForWorkflow('job', 'attempt', 1, false, async () => new Response(''), async () => row('FAILED')))
      .rejects.toThrow(/stream/);
    await expect(waitForWorkflow('job', 'wrong', 1, false, eventStream, async () => row('FAILED')))
      .rejects.toThrow(/identity/);
    await expect(waitForWorkflow('job', 'attempt', 1, false, eventStream, async () => row('')))
      .rejects.toThrow(/no status/);
  });

  test('with a real socket, only matching events wake a read and an idle deadline does not poll', async () => {
    let reads = 0;
    const log: string[] = [];
    const paths: URL[] = [];
    let send = true;
    const server = createServer((req, res) => {
      const url = new URL(req.url!, 'http://localhost');
      paths.push(url);
      expect(req.headers.authorization).toBe('Bearer unit-test');
      if (url.pathname.endsWith('/events')) {
        log.push('subscribe');
        res.writeHead(200, { 'Content-Type': 'text/event-stream; charset=utf-8' });
        res.write(': connected\n\n' + evt('other'));
        if (send) res.write(evt() + evt());
      } else {
        log.push('read');
        res.end(JSON.stringify(row(++reads === 2 ? 'COMPLETED' : 'STARTED')));
      }
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    const saved = { ...process.env };
    try {
      process.env.RESEARCH_BASE = 'http://127.0.0.1:' + (server.address() as AddressInfo).port;
      process.env.HANZO_API_KEY = 'unit-test';
      delete process.env.HANZO_API_KEY_FILE;
      const wait = async (timeout_seconds: number) => {
        const out = await researchTool.handler({ action: 'queue', subaction: 'wait', id: 'job',
          run_id: 'attempt', timeout_seconds });
        return JSON.parse(out.content[0].text ?? '');
      };
      expect((await wait(3601)).error.code).toBe('INVALID_ARGS');
      const r = await wait(5);
      expect(r.data).toMatchObject({ terminal: true, source: 'event', reads: 2, reconnections: 0 });
      expect(JSON.stringify(r)).not.toContain('sensitive');
      expect(log).toEqual(['subscribe', 'read', 'read']);
      expect(Object.fromEntries(paths[0].searchParams)).toEqual({
        namespace: 'gpu-jobs', view: 'signals', workflow_id: 'job', run_id: 'attempt',
      });
      expect(paths[1].pathname).toBe('/v1/workflow/namespaces/gpu-jobs/activities/job/attempt');
      send = false;
      expect((await wait(1)).data).toMatchObject({ terminal: false, source: 'deadline', reads: 1 });
      expect(log.slice(3)).toEqual(['subscribe', 'read']);
    } finally {
      for (const key of ['HANZO_API_KEY_FILE', 'HANZO_API_KEY', 'RESEARCH_BASE']) {
        if (saved[key] === undefined) delete process.env[key];
        else process.env[key] = saved[key];
      }
      server.closeAllConnections();
      server.close();
    }
  }, 12000);
});
