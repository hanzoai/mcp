import { expect, test } from '@jest/globals';
import { acknowledged, assignedPost, declaredScientist, registration } from '../../src/tools/research-registration.js';

test('the controller declaration round trips separately from the model under test', () => {
  const declaration = { model: 'controller', model_revision: 'revision', harness: 'codex', host: 'host' };
  const row = { id: 'r', benchmark: 'task', system: 'subject', scientist: declaration };
  const input = { action: 'start', kind: 'run', body: { runs: [row] } };
  const data = registration(input);
  expect(data.runs[0]).toEqual({ ...row, agent_model: 'controller', agent_harness: 'codex' });
  expect(declaredScientist(data.runs[0])).toEqual(declaration);
  expect(registration({ body: data })).toEqual(data);
  expect(registration({ action: 'start', kind: 'run', ...row })).toEqual(data);
  expect(input.body.runs[0]).toEqual(row);
});

test('only IAM and Eval can supply author or measured evidence', () => {
  const row = { id: 'r', benchmark: 'task', agent_model: 'controller' };
  for (const key of ['by', 'when', 'ended', 'measures', 'questions', 'answered', 'checkpoint_sha256', 'receipt_sha256', 'agent_host'])
    expect(() => registration({ body: { ...row, [key]: 1 } })).toThrow();
  expect(() => registration({ body: { ...row, scientist: { model: 'other' } } })).toThrow();
  expect(() => registration({ body: { ...row, scientist: { worker: 'machine' } } })).toThrow();
  expect(() => registration({ body: { runs: [] } })).toThrow();
  expect(acknowledged({ recorded: 1 })).toBe(false);
  expect(acknowledged({ project: 'lab', canonical: 1, recorded: 0 })).toBe(true);
});

const assignment = { namespace: 'gpu-jobs', workflow_id: 'task:group', execution_id: 'execution.1', attempt: 1 };
const item = { id: 'experiment', benchmark: 'suite', system: 'series/target', assignment };

test('assigned runs keep exact Tasks identity and controller declarations distinct', () => {
  const body = { ...item, scientist: { model: 'controller', harness: 'runner' } };
  const request = registration({ action: 'start', kind: 'run', project: 'default', body });
  expect(request.runs).toEqual([{ ...body, agent_model: 'controller', agent_harness: 'runner' }]);
  expect(registration({ body: request })).toEqual(request);
  expect(registration({ action: 'start', project: 'default', ...item })).toEqual({ runs: [item] });
  expect(registration({ body: { ...item, assignment: { ...assignment, namespace: 'gpu', attempt: 2147483647 } } })
    .runs[0].assignment).toEqual({ ...assignment, namespace: 'gpu', attempt: 2147483647 });
  const receipt = { project: 'default', recorded: 1, canonical: 1, assignment_count: 1 };
  expect(acknowledged(receipt, request)).toBe(true);
  expect(acknowledged({ ...receipt, recorded: 0 }, request)).toBe(true);
  for (const patch of [{ project: 'other' }, { assignment_count: undefined }, { assignment_count: 2 },
    { assignment_count: '1' }, { canonical: 0 }, { recorded: 2 }])
    expect(acknowledged({ ...receipt, ...patch }, request)).toBe(false);
});

test('reject incomplete, aliased and noncanonical Tasks references', () => {
  const submit = (ref: unknown) => registration({ body: { ...item, assignment: ref } });
  for (const key of Object.keys(assignment))
    expect(() => submit(Object.fromEntries(Object.entries(assignment).filter(([k]) => k !== key)))).toThrow();
  for (const bad of [undefined, null, false, [], 'job', [assignment]]) expect(() => submit(bad)).toThrow();
  for (const patch of [{ namespace: 'science' }, { workflow_id: 'unknown' }, { workflow_id: 'x'.repeat(129) },
    { workflow_id: 'token-invalid' }, { execution_id: 'path/job' }, { execution_id: ' leading' },
    { attempt: 0 }, { attempt: -1 }, { attempt: 1.5 }, { attempt: 2147483648 }, { attempt: '1' },
    { job_id: 'alias' }, { run_id: 'alias' }, { worker: 'worker' }, { autonomous: true }, { model: 'subject' }])
    expect(() => submit({ ...assignment, ...patch })).toThrow();
});

test('an assignment cannot change project, kind, subject, author or measured evidence', () => {
  for (const patch of [{ project: 'other' }, { project: null }, { kind: 'study' }, { kind: 'experiment' },
    { by: 'person' }, { assignment }]) expect(() => registration({ ...patch, body: item })).toThrow();
  expect(() => registration({ body: { runs: [item, item] } })).toThrow();
  for (const patch of [{ id: '' }, { system: 'unknown' }, { reader: 'different' }, { by: 'person' }, { measures: {} }])
    expect(() => registration({ body: { ...item, ...patch } })).toThrow();
  expect(() => registration({ agent_model: 'first', body: { ...item, scientist: { model: 'second' } } })).toThrow();
});

test('only a Tasks-linked run write selects private transport', () => {
  const path = '/v1/research/runs';
  const request = registration({ body: item });
  expect(assignedPost('POST', path, request)).toBe(true);
  for (const method of ['GET', 'PUT', 'PATCH', 'DELETE']) expect(assignedPost(method, path, request)).toBe(false);
  for (const other of ['/v1/research/studies', '/v1/science/runs', path + '/other'])
    expect(assignedPost('POST', other, request)).toBe(false);
  for (const plain of [undefined, { runs: [] }, { runs: [{ notes: 'assignment' }] }])
    expect(assignedPost('POST', path, plain)).toBe(false);
});
