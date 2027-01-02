/**
 * research — source-cited web research: one question to POST /v1/search/ask.
 * Builds, runs and evidence are the `science` tool (./science.ts).
 */

import { Tool, ToolResult } from '../types/index.js';
import { hanzoFetch, requireHanzoToken, SignedOut } from './hanzo-auth.js';
import { apiBase, moved } from './science.js';

function decodeFrames(body: string): any[] {
  const out: any[] = [];
  let data = '';
  const flush = () => {
    const payload = data.trim();
    data = '';
    if (!payload || payload === '[DONE]') return;
    try {
      out.push(JSON.parse(payload));
    } catch {}
  };
  for (const line of body.split(/\r?\n/)) {
    if (!line.trim()) {
      flush();
      continue;
    }
    if (line.startsWith('data:')) {
      const rest = line.slice(5);
      if (data) data += '\n';
      data += rest.startsWith(' ') ? rest.slice(1) : rest;
    }
  }
  flush();
  return out;
}

function foldStream(events: any[]): Record<string, unknown> {
  const errEvt = events.find((e) => e?.type === 'error');
  if (errEvt) throw new Error(String(errEvt.error || 'answer failed'));

  let answer = '';
  let sources: Array<Record<string, string>> = [];
  let followUps: unknown[] = [];
  let done = false;

  const mapSource = (s: any) => ({
    url: typeof s?.url === 'string' ? s.url : '',
    title: typeof s?.title === 'string' ? s.title : '',
    favicon: typeof s?.favicon === 'string' ? s.favicon : '',
  });

  for (const e of events) {
    switch (e?.type) {
      case 'text':
        answer += typeof e.delta === 'string' ? e.delta : '';
        break;
      case 'sources':
        if (Array.isArray(e.sources)) sources = e.sources.map(mapSource);
        break;
      case 'follow_ups':
        if (Array.isArray(e.questions)) followUps = e.questions;
        break;
      case 'done':
        done = true;
        if (typeof e.answer === 'string' && e.answer) answer = e.answer;
        if (Array.isArray(e.sources) && e.sources.length) sources = e.sources.map(mapSource);
        break;
    }
  }
  if (!answer) throw new Error('stream ended without an answer');
  return {
    answer,
    sources,
    follow_ups: followUps,
    complete: done,
  };
}

function answer(ok: boolean, data: unknown, error: { code: string; message: string } | null): ToolResult {
  const text = JSON.stringify({ ok, data, error, meta: { tool: 'research', action: 'research' } }, null, 2);
  return { content: [{ type: 'text', text }], ...(ok ? {} : { isError: true }) };
}

const refuse = (code: string, message: string) => answer(false, null, { code, message });

export const researchTool: Tool = {
  name: 'research',
  description:
    'Ask a question of the web and get a source-cited report (/v1/search/ask). Builds, runs and evidence are the `science` tool.',
  inputSchema: {
    type: 'object',
    properties: { query: { type: 'string', description: 'The question to research' } },
    required: ['query'],
  },
  handler: async (args: any = {}): Promise<ToolResult> => {
    if (typeof args.action === 'string') {
      const hint = args.action === 'search' || args.action === 'research' ? 'drop `action`' : moved(args.action);
      return refuse('INVALID_ARGS', `research takes a question only; ${hint}`);
    }
    const auth = requireHanzoToken();
    if (!auth.ok) return refuse('NO_API_KEY', auth.error);
    const query = typeof args.query === 'string' ? args.query.trim() : '';
    if (!query) return refuse('INVALID_ARGS', 'query required');
    try {
      const r = await hanzoFetch(`${apiBase()}/v1/search/ask`, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'text/event-stream',
          Authorization: `Bearer ${auth.token}`,
        },
        body: JSON.stringify({ q: query, mode: 'research' }),
      });
      const raw = await r.text();
      if (!r.ok) return refuse('UPSTREAM', `${r.status} ${raw.trim()}`);
      return answer(true, { ...foldStream(decodeFrames(raw)), query }, null);
    } catch (e: any) {
      return refuse(e instanceof SignedOut ? 'SIGNED_OUT' : 'UPSTREAM', e?.message || String(e));
    }
  },
};

export const researchTools: Tool[] = [researchTool];
