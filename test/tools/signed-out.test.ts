/**
 * A 401 from api.hanzo.ai is the person being signed out, and every Hanzo tool says so the same way:
 * `signed out — sign in`, then the one action. Never the status, never the server's words.
 */

import { describe, test, expect, beforeEach, afterEach, jest } from '@jest/globals';
import { SIGNED_OUT_TEXT } from '../../src/tools/hanzo-auth.js';
import { trackerBoardsTool } from '../../src/tools/tracker.js';
import { kaiDecideTool } from '../../src/tools/kai.js';
import { codingTool } from '../../src/tools/coding.js';
import { msgTool } from '../../src/tools/msg.js';
import { jobsTool } from '../../src/tools/jobs.js';
import { researchTool } from '../../src/tools/research.js';
import { scienceTool } from '../../src/tools/science.js';
import { crmTool } from '../../src/tools/crm.js';
import { llmTool } from '../../src/tools/llm.js';
import { codeSearchTool } from '../../src/tools/code-intel.js';
import { hanzoTool } from '../../src/tools/unified/hanzo.js';

const KEYS = ['HANZO_API_KEY', 'HANZO_USER_KEY', 'API_KEY', 'API_TOKEN', 'HANZO_TOKEN', 'HANZO_API_URL', 'HANZO_API_BASE', 'HANZO_CLOUD_API', 'API_URL', 'LOCAL_KAI_URL', 'KAI_URL', 'RESEARCH_BASE'];

describe('a 401 is signed out, in every tool', () => {
  const saved: Record<string, string | undefined> = {};
  const realFetch = globalThis.fetch;

  beforeEach(() => {
    for (const k of KEYS) {
      saved[k] = process.env[k];
      delete process.env[k];
    }
    process.env.HANZO_API_KEY = 'sk-dead';
    process.env.HANZO_API_URL = 'https://api.example.test';
    (globalThis as any).fetch = jest.fn(
      async () =>
        new Response('{"code":"unauthorized","detail":"a validated principal is required: send Authorization","status":401,"title":"Unauthorized"}', {
          status: 401,
          headers: { 'content-type': 'application/json' },
        }),
    );
  });

  afterEach(() => {
    globalThis.fetch = realFetch;
    for (const k of KEYS) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
  });

  const cases: Array<[string, () => Promise<any>]> = [
    ['tracker_boards', () => trackerBoardsTool.handler({})],
    ['kai_decide', () => kaiDecideTool.handler({ state: 'x', questions: { q: { type: 'noul', instructions: 'is it?' } } })],
    ['coding', () => codingTool.handler({ action: 'progress', session: 's1' })],
    ['msg', () => msgTool.handler({ action: 'inbox' })],
    ['jobs', () => jobsTool.handler({ action: 'list' })],
    ['research', () => researchTool.handler({ query: 'x' })],
    ['science', () => scienceTool.handler({ action: 'runs' })],
    ['crm', () => crmTool.handler({ action: 'objects' })],
    ['llm models', () => llmTool.handler({ action: 'models' })],
    ['code search', () => codeSearchTool.handler({ q: 'x' })],
    ['hanzo router (fleet)', () => hanzoTool.handler({ resource: 'iam', action: 'get_iam_users' })],
  ];

  test.each(cases)('%s', async (_name, call) => {
    const out = await call();
    const text: string = out.content.map((c: any) => c.text).join('\n');
    expect(out.isError).toBe(true);
    expect(text).toContain('signed out — sign in');
    expect(text).toContain(SIGNED_OUT_TEXT);
    expect(text).not.toMatch(/\b401\b|principal|Unauthorized/i);
  });
});
