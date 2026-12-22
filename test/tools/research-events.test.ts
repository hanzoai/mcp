import { expect, test } from '@jest/globals';
import { existsSync } from 'node:fs';
import { createServer, ServerResponse } from 'node:http';
import { AddressInfo } from 'node:net';
import { resolve } from 'node:path';
import { eventReceipt } from '../../src/tools/research-events.js';
import { researchTool, RESEARCH_ACTIONS } from '../../src/tools/research.js';

const args = { action: 'events', id: 'lcb-7', run_id: 'attempt2', namespace: 'gpu-jobs', wait_ms: 2000 };
const receipt = { id: 'lcb-7', run_id: 'attempt2', namespace: 'gpu-jobs', status: 'COMPLETED', terminal: true, source: 'event_confirmed' };
const raw = (data: unknown) => JSON.stringify({ content: [{ text: JSON.stringify({
  ok: true, data, meta: { action: 'events', tool: 'research' },
}) }] });

test('event receipt binds both ids and only exports known fields', () => {
  expect(RESEARCH_ACTIONS).toContain('events');
  expect(RESEARCH_ACTIONS).not.toContain('watch');
  expect(eventReceipt(raw({ ...receipt, input: 'SECRET' }), args)).toEqual({ ok: true, data: receipt });
  for (const edit of [{ id: 'OTHER' }, { run_id: 'r1' }, { namespace: 'runs' }, { status: 'SECRET' }, { source: 'SECRET' }, { terminal: false }]) {
    const result = eventReceipt(raw({ ...receipt, ...edit }), args);
    expect(result.ok).toBe(false);
    expect(JSON.stringify(result)).not.toContain('SECRET');
  }
  expect(eventReceipt('PRIVATE', args).ok).toBe(false);
});

test('only known diagnostics survive a native stream error', () => {
  const r = JSON.stringify({ content: [{ text: JSON.stringify({
    ok: false, error: { code: 'STREAM_GAP', message: 'SECRET' },
    meta: { tool: 'research', action: 'events', phase: 'listening', last_observed: 'STARTED', input: 'SECRET' },
  }) }] });
  expect(eventReceipt(r, args)).toEqual({ ok: false, code: 'STREAM_GAP',
    message: 'Job state unknown. Phase listening. Last observed STARTED.' });
  expect(JSON.stringify(eventReceipt(r.replace('STARTED', 'SECRET'), args))).not.toContain('SECRET');
});

test('no native runtime fails closed before login or network', async () => {
  const save = process.env.HANZO_MCP_NATIVE;
  try {
    process.env.HANZO_MCP_NATIVE = 'relative';
    const r = await researchTool.handler(args);
    expect(JSON.stringify(r)).toContain('NATIVE_REQUIRED');
  } finally {
    if (save === undefined) delete process.env.HANZO_MCP_NATIVE;
    else process.env.HANZO_MCP_NATIVE = save;
  }
});

const bin = resolve('rust/target/debug/hanzo-mcp' + (process.platform === 'win32' ? '.exe' : ''));
const nativeTest = existsSync(bin) ? test : test.skip;

nativeTest('real Rust child uses one SSE and two exact reads under the same identity', async () => {
  const seen: string[] = [];
  let disconnect = false;
  let stream: ServerResponse | undefined;
  const server = createServer((req, res) => {
    seen.push([req.method, req.url, req.headers.authorization, req.headers['x-org-id']].join(' '));
    if (seen.length === 1) {
      stream = res;
      res.writeHead(200, { 'Content-Type': 'text/event-stream' });
      res.write(': hello\n\n');
      return;
    }
    res.writeHead(200, { 'Content-Type': 'application/json', Connection: 'close' });
    res.end(JSON.stringify({ execution: { workflowId: 'lcb-7', runId: 'attempt2' }, status: seen.length === 2 ? 'STARTED' : 'COMPLETED', result: 'PRIVATE' }));
    if (seen.length === 2 && disconnect) {
      stream!.end();
    } else if (seen.length === 2) {
      stream!.write('event: activity.completed\ndata: {"kind":"activity.completed","namespace":"gpu-jobs","workflow_id":"lcb-7","run_id":"attempt2","data":{"input":"PRIVATE"}}\n\n');
    }
  });
  await new Promise<void>(r => server.listen(0, '127.0.0.1', r));
  const before = process.env;
  try {
    process.env = { ...before, HANZO_MCP_NATIVE: bin,
      RESEARCH_BASE: 'http://127.0.0.1:' + (server.address() as AddressInfo).port,
      HANZO_API_KEY: 'test-key', HANZO_ORG: 'org-test' };
    delete process.env.HANZO_API_KEY_FILE;
    const res = await researchTool.handler(args);
    expect(JSON.parse(String(res.content[0].text)).data).toEqual(receipt);
    expect(JSON.stringify(res)).not.toContain('PRIVATE');
    const read = 'GET /v1/workflow/namespaces/gpu-jobs/activities/lcb-7/attempt2 Bearer test-key org-test';
    expect(seen).toEqual(['GET /v1/flow/events?namespace=gpu-jobs&workflow_id=lcb-7&run_id=attempt2&view=signals Bearer test-key org-test', read, read]);
    seen.length = 0;
    disconnect = true;
    const missing = await researchTool.handler(args);
    expect(missing.isError).toBe(true);
    expect(JSON.parse(String(missing.content[0].text)).error).toEqual({
      code: 'STREAM_GAP', message: 'Job state unknown. Phase listening. Last observed STARTED.',
    });
    expect(seen).toHaveLength(2);
    expect(JSON.stringify(missing)).not.toContain('PRIVATE');
  } finally {
    process.env = before;
    stream?.end();
    server.closeAllConnections();
    await new Promise<void>(r => server.close(() => r()));
  }
});
