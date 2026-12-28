import { expect, test } from '@jest/globals';
import { liveRequest, validZooResult } from '../../src/tools/zoo-research.js';
import { reportRequest, validReport } from '../../src/tools/zoo-reports.js';

test('private declarations cannot assert a worker claim, ownership or a revision phase', () => {
  const args = {
    agent_id: 'lab:research', agent_harness: 'codex', agent_llm: 'controller', target_model: 'target',
    step_current: 0, step_total: 2, phase: 'eval',
  };
  expect(reportRequest('agent_heartbeat', args, 'lab')).toEqual({
    method: 'POST', path: '/v1/zoo/agents/heartbeat', body: { ...args, org: 'lab' },
  });
  for (const field of [
    { source: 'declared' }, { actor: 'reviewer' }, { step_current: 3 }, { phase: 'training' },
    { include_private: false }, { agent_id: 'a/b' }, { ttl_seconds: 3601 }, { job_id: 'a\nb' },
  ]) expect(() => reportRequest('agent_heartbeat', { ...args, ...field })).toThrow();
  expect(reportRequest('agent_delete', { agent_id: args.agent_id }, 'lab')).toEqual({
    method: 'DELETE', path: '/v1/zoo/agents/lab%3Aresearch', query: { org: 'lab' },
  });
});

test('an independent release decision is distinct from publication', () => {
  const args = { id: 'zen7-35b-a3b', decision: 'approve', subject_digest: 'a'.repeat(64), include_private: true };
  expect(reportRequest('review', args)).toEqual({
    method: 'POST', path: '/v1/zoo/updates',
    body: { subject_id: args.id, action: args.decision, subject_digest: args.subject_digest },
  });
  expect(() => reportRequest('review', { ...args, id: 'zen7' })).toThrow();
  expect(() => reportRequest('review', { ...args, include_private: false })).toThrow();
  expect(() => reportRequest('publish', args)).toThrow();
});

test('editorial actions preserve explicit clears and require exact release and claim IDs', () => {
  const model = { id: 'zen7-35b-a3b', include_private: true };
  const body = { subject_digest: 'b'.repeat(64), published_claims: [], published_summary: '', publish_gate_receipts: false };
  const path = '/v1/zoo/models/zen7-35b-a3b/publish';
  expect(reportRequest('publish', { ...model, ...body })).toEqual({ method: 'POST', path, body });
  const c = {
    track: 'efficiency', label: 'speed / latency_ms', value: '0',
    methodology: 'elapsed time', receipt_ref: 'c'.repeat(64),
  };
  const claim = (published_claims: unknown) => reportRequest('publish', { ...model, ...body, published_claims });
  expect(claim([c]).body?.published_claims).toEqual([c]);
  for (const invalid of [[c, c], [{ ...c, track: 'adaptive_zen8' }], [{ ...c, value: 1 }], null])
    expect(() => claim(invalid)).toThrow();
  expect(() => reportRequest('retract', model)).toThrow();
  expect(reportRequest('retract', { ...model, claim_id: 'all' })).toEqual({ method: 'DELETE', path: path + '/all' });
  expect(validReport('retract', path + '/all', undefined, { visibility: 'private_included', model: { id: 'other' } })).toBe(false);
});

test('live uses only private Zoo evidence and rejects unsupported scopes', () => {
  expect(liveRequest({ action: 'live', system: 'zen7', limit: 1, cursor: 'next' }))
    .toBe('/v1/zoo/fleet?include_private=true&model=zen7&cursor=next&limit=1');
  for (const field of [{ project: 'other' }, { study: 'study' }, { history: true }, { limit: 201 }])
    expect(() => liveRequest(field)).toThrow();
  expect(validZooResult('fleet', { data: [], total: 0 }, true)).toBe(false);
});
