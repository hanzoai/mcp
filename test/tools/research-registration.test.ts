import { expect, test } from '@jest/globals';
import { acknowledged, declaredScientist, registration } from '../../src/tools/research-registration.js';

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
