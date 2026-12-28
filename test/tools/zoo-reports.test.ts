import { expect, test } from '@jest/globals';
import { dashboardLinks, fleetResult, liveRequest, researchRequest, validZooResult } from '../../src/tools/zoo-research.js';
import { matchesRelease, releaseSubject, reportRequest, reviewedArtifact, validAudit, validReport } from '../../src/tools/zoo-reports.js';

test('dashboard discovery separates the app stream from native tenant topics', () => {
  expect(dashboardLinks('https://api.hanzo.ai/', 'lab')).toEqual({
    dashboard_url: 'https://zen-zoo.hanzo.app',
    stream_url: 'https://api.hanzo.ai/v1/zoo/stream',
    realtime: { protocol: 'zap', endpoint: 'https://api.hanzo.ai/v1/zap', ws_endpoint: 'wss://api.hanzo.ai/v1/ws',
      subjects: { public: 't-lab-zoo.public', private: 't-lab-zoo.private' } },
  });
  const local = dashboardLinks('http://localhost:3000', 'lab');
  expect(local.dashboard_url).toBe('http://localhost:3000/v1/zoo/dashboard');
  expect(local.realtime.ws_endpoint).toBe('ws://localhost:3000/v1/ws');
});

test('confirm and revoke bind the only private audit matching artifact, evidence and revision', () => {
  const path = '/v1/zoo/families/zen/generations/zen7/confirm';
  const pin = { artifact_key: 'bf16:zenlm/zen7', weight_sha256: 'a'.repeat(64), evidence_digest: 'b'.repeat(64) };
  const confirm = { ...pin, confirmed: true }, revoke = { ...pin, confirmed: false };
  const hf_revision = 'c'.repeat(40);
  const ready = { ...revoke, hf_revision, family: 'zen', generation: 'zen7', visibility: 'private',
    status: 'ready', hf_repo: 'zenlm/zen7', format: 'BF16' };
  const approved = { ...ready, confirmed: true, status: 'confirmed', confirmed_sha256: pin.weight_sha256, confirmed_by: 'reviewer' };
  const detail = { visibility: 'private_included', generation: { id: 'zen7' }, family: 'zen', audits: [ready] };
  expect(reviewedArtifact(path, confirm, detail)).toBe(hf_revision);
  expect(reviewedArtifact(path, revoke, { ...detail, audits: [approved] })).toBe(hf_revision);
  for (const change of [{ visibility: 'public' }, { family: 'other' }, { audits: [ready, ready] },
    ...[{ status: 'pending' }, { confirmed: true }, { artifact_key: 'other' }, { hf_revision: 'main' },
      { weight_sha256: 'f'.repeat(64) }, { evidence_digest: 'e'.repeat(64) }]
      .map(c => ({ audits: [{ ...ready, ...c }] })),
  ]) expect(reviewedArtifact(path, confirm, { ...detail, ...change })).toBeUndefined();
  const result = { visibility: 'private_included', audit: approved };
  expect(validAudit(path, confirm, hf_revision, result)).toBe(true);
  expect(validAudit(path, revoke, hf_revision, { ...result, audit: ready })).toBe(true);
  expect(validAudit(path, revoke, hf_revision, result)).toBe(false);
  for (const change of [{ confirmed_by: '' }, { hf_revision: 'e'.repeat(40) }, { status: 'ready' },
    { confirmed_sha256: 'f'.repeat(64) }, { evidence_digest: 'd'.repeat(64) }, { generation: 'zen6' },
  ]) expect(validAudit(path, confirm, hf_revision, { ...result, audit: { ...approved, ...change } })).toBe(false);
  const report = { format: ready.format, hf_repo: ready.hf_repo, hf_revision, weight_sha256: pin.weight_sha256 };
  const audits = path.replace('/confirm', '/audits');
  expect(validAudit(audits, report, undefined, { ...result, audit: ready })).toBe(true);
  expect(validAudit(audits, report, undefined, result)).toBe(false);
});

test('publication requires the exact private grant, paired evidence and editorial decision', () => {
  const id = 'zen7-35b-a3b', subject_digest = 'a'.repeat(64);
  const claim = { id: 'b'.repeat(64), track: 'efficiency', label: 'speed / latency_ms',
    value: '0', methodology: 'elapsed time', receipt_ref: 'c'.repeat(64) };
  const publication = { subject_digest, publish_gate_receipts: false, published_claims: [claim] };
  const { path, body } = reportRequest('publish', { id, include_private: true, published_summary: '', ...publication });
  const subject = releaseSubject('publish', path, body)!;
  const gates = { paired_certified: true, publication_allowed: true, subject_digest };
  const model = { id, certified: true, gates_summary: gates, publication };
  const detail = { visibility: 'private_included', model };
  const acknowledged = (row: unknown) => validReport('publish', path, body, row);
  expect(matchesRelease(subject, detail)).toBe(true);
  expect(acknowledged(detail)).toBe(true);
  for (const bad of [
    { ...detail, visibility: 'public' }, { ...detail, model: { ...model, id: 'other' } },
    { ...detail, model: { ...model, certified: false } },
    ...[{ paired_certified: false }, { publication_allowed: false }, { subject_digest: 'd'.repeat(64) }]
      .map(change => ({ ...detail, model: { ...model, gates_summary: { ...gates, ...change } } })),
  ]) {
    expect(matchesRelease(subject, bad)).toBe(false);
    expect(acknowledged(bad)).toBe(false);
  }
  for (const change of [
    { subject_digest: 'd'.repeat(64) }, { published_summary: 'stale' }, { publish_gate_receipts: true },
    { published_claims: [] }, { published_claims: [claim, claim] },
    ...[{ id: 'e'.repeat(64) }, { value: '1' }, { receipt_ref: 'f'.repeat(64) }]
      .map(c => ({ published_claims: [{ ...claim, ...c }] })),
  ]) expect(acknowledged({ ...detail, model: { ...model, publication: { ...publication, ...change } } })).toBe(false);
});

test('approval creates a grant, but revocation and retraction must survive lapsed certification', () => {
  const id = 'zen7-35b-a3b', subject_digest = 'a'.repeat(64);
  const args = { id, include_private: true, subject_digest };
  const { path, body } = reportRequest('review', { ...args, decision: 'approve' });
  const subject = releaseSubject('review', path, body)!;
  const gates = { paired_certified: true, publication_allowed: false, subject_digest };
  const model = { id, certified: false, gates_summary: gates };
  const detail = { visibility: 'private_included', model };
  expect(matchesRelease(subject, detail)).toBe(true);
  expect(matchesRelease({ ...subject, approved: true }, detail)).toBe(false);
  expect(matchesRelease({ ...subject, digest: 'b'.repeat(64) }, detail)).toBe(false);
  const revoke = reportRequest('review', { ...args, decision: 'revoke' });
  expect(releaseSubject('review', path, revoke.body)).toBeUndefined();
  const review = { id: 'decision', kind: 'review', visibility: 'private', title: 'Release review · revoke',
    message: '', receipt_ref: subject_digest, model_slug: id, created_at: '2026-12-27T01:00:00Z' };
  expect(validReport('review', path, revoke.body, review)).toBe(true);
  expect(validReport('review', path, body, review)).toBe(false);
  expect(validReport('review', path, revoke.body, { ...review, message: 'changed' })).toBe(false);
  const claim_id = 'f'.repeat(64);
  const req = reportRequest('retract', { id, include_private: true, claim_id });
  expect(releaseSubject('retract', req.path, req.body)).toBeUndefined();
  const withdrawn = (claims: unknown[]) => validReport('retract', req.path, req.body,
    { ...detail, model: { ...model, publication: { updated_at: review.created_at, published_claims: claims } } });
  expect(withdrawn([])).toBe(true);
  expect(withdrawn([{ id: claim_id }])).toBe(false);
});

test('private declarations cannot assert a worker claim, ownership or a revision phase', () => {
  const args = {
    agent_id: 'lab:research', agent_harness: 'codex', agent_llm: 'controller', target_model: 'target',
    step_current: 0, step_total: 2, phase: 'eval',
  };
  expect(reportRequest('agent_heartbeat', args, 'lab')).toEqual({
    method: 'POST', path: '/v1/zoo/agents/heartbeat', body: { ...args, org: 'lab' },
  });
  for (const declared_autonomous of [true, false]) {
    const { body, path } = reportRequest('agent_heartbeat', { ...args, declared_autonomous });
    expect(body?.declared_autonomous).toBe(declared_autonomous);
    const at = new Date().toISOString();
    const agent = { ...args, source: 'declared', status: 'active', updated_at: at, last_heartbeat_at: at };
    const accepted = (a: object) => validReport('agent_heartbeat', path, body, { visibility: 'private_included', agent: a });
    expect(accepted({ ...agent, declared_autonomous })).toBe(true);
    expect(accepted(agent)).toBe(false);
    expect(accepted({ ...agent, declared_autonomous: !declared_autonomous })).toBe(false);
  }
  for (const field of [
    { autonomous: true }, { verified: true }, { declared_autonomous: 'true' }, { declared_autonomous: null },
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

test('private Science roster is independent of managed queue access', () => {
  const route = (args: Record<string, unknown>, managed?: boolean) =>
    researchRequest('fleet', { include_scientists: true, ...args }, 'lab', managed, String);
  expect(route({})).toEqual({ method: 'GET', path: '/v1/zoo/fleet', query: { org: 'lab', include_scientists: true } });
  expect(route({}, false)).toEqual(route({}));
  expect(route({ limit: 3 }, true).query).toEqual({ org: 'lab', include_scientists: true, include_private: true, limit: 3 });
  for (const bad of [{ project: 'other' }, { model: 'base' }, { since: 'now' }, { cursor: 'next' },
    { history: true }, { limit: 2 }, { include_scientists: 'true' }]) expect(() => route(bad)).toThrow();
});

test('only a current, scoped declaration can identify a Science controller', () => {
  const now = Date.now();
  const at = (seconds: number) => new Date(now + 1000 * seconds).toISOString();
  const scientist = { project: 'study', source: 'declared', host: 'machine', agent_id: 'reader', status: 'idle',
    last_seen: at(-10), expires_at: at(290), model: 'lab/reader' };
  const roster = { visibility: 'private_included', org: 'lab', project: 'study', generated_at: at(0),
    scientist_source: 'ready', scientists: [scientist], sources: { queue: 'omitted' }, data: [], total: 0 };
  const read = (changes: object) => fleetResult({ ...roster, ...changes }, false, true, 'lab');
  expect(read({ scientists: [] }).scientists).toEqual([]);
  expect(read({ agents: [{}] })).not.toHaveProperty('agents');
  expect(read({}).scientists).toEqual([scientist]);
  for (const scientist_scope of ['own_reports', 'project']) {
    expect(read({ scientist_scope }).scientist_scope).toBe(scientist_scope);
  }
  expect(() => read({ scientist_scope: 'org' })).toThrow();
  expect(() => read({ generated_at: at(-91) })).toThrow();
  for (const autonomous of [true, false]) {
    const scientists = [{ ...scientist, autonomous }];
    expect(read({ scientists }).scientists).toEqual(scientists);
  }
  for (const scientist_source of ['omitted', 'unsupported', 'unavailable', undefined])
    expect(() => read({ scientist_source, scientists: [] })).toThrow(/Science declarations/);
  for (const bad of [{ org: 'other' }, { project: '' }, { project: 'other' }, { visibility: 'public' },
    { scientists: null }, { error: 'unavailable' }, { scientists: [scientist, scientist] }, { generated_at: at(-4000) }])
    expect(() => read(bad)).toThrow();
  for (const bad of [{ source: 'verified' }, { host: '' }, { agent_id: 'unknown' }, { expires_at: at(-1) },
    { last_seen: at(50) }, { expires_at: at(4000) }, { autonomous: null }, { worker: 'machine' }, { project: 'other' }])
    expect(() => read({ scientists: [{ ...scientist, ...bad }] })).toThrow();
  const both = { ...roster, observed_at: at(0), sources: { queue: 'ready' }, agents: [], alerts: [], summary: {} };
  expect(fleetResult(both, true, true, 'lab')).toEqual(both);
  expect(() => fleetResult(both, false, true, 'lab')).toThrow();
  expect(() => fleetResult(both, true, false, 'lab')).toThrow();
});

test('a managed job needs a current signed claim within the attempt and lease', () => {
  const now = Date.now();
  const at = (n: number) => new Date(now + n * 1000).toISOString();
  const job = { job_id: 'job', namespace: 'gpu', run_id: 'run', attempt: 2, state: 'running',
    claim: 'signed_device', heartbeat_state: 'fresh', claimed_worker: 'machine',
    started: at(-8), heartbeat: at(-3), worker_observed_at: at(-8).slice(0, 19) + 'Z', lease_expiry: at(60) };
  const valid = (delta: object, p: object = {}) => validZooResult('fleet', { visibility: 'private_included',
    org: 'lab', generated_at: at(0), observed_at: at(-1), sources: { queue: 'ready', claims: 'ready' },
    agents: [], alerts: [], summary: {}, total: 1, data: [{ kind: 'job', source: 'compute', id: 'key', status: 'running',
      job: { ...job, ...delta } }], ...p }, true);
  expect(valid({})).toBe(true);
  for (const d of [{ started: at(-2) }, { worker_observed_at: at(-10) }, { worker_observed_at: at(9) },
    { lease_expiry: at(-1) }, { heartbeat: at(5) }, { started: at(-200), worker_observed_at: at(-91) },
    { started: at(-8).slice(0, 19) + '.000000002Z', heartbeat: at(-8).slice(0, 19) + '.000000001Z' }])
    expect(valid(d)).toBe(false);
  expect(valid({}, { observed_at: at(-91) })).toBe(false);
  expect(valid({}, { sources: { queue: 'ready', claims: 'unavailable' } })).toBe(false);
});

test('live uses only private Zoo evidence and rejects unsupported scopes', () => {
  expect(liveRequest({ action: 'live', system: 'zen7', limit: 1, cursor: 'next' }))
    .toBe('/v1/zoo/fleet?include_private=true&model=zen7&cursor=next&limit=1');
  for (const field of [{ project: 'other' }, { study: 'study' }, { history: true }, { limit: 201 }])
    expect(() => liveRequest(field)).toThrow();
  expect(validZooResult('fleet', { data: [], total: 0 }, true)).toBe(false);
});
