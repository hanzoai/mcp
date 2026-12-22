import { describe, test, expect } from '@jest/globals';
import { researchTool, RESEARCH_ACTIONS, FLOW_EVENTS_PATH } from '../../src/tools/research.js';
import { CANONICAL_TOOL_NAMES } from '../../src/tools/unified/index.js';

describe('canonical research tool surface', () => {
  test('preserves exact 21 canonical tools and exposes canonical /v1/flow + /v1/fleet + /v1/research actions', () => {
    expect(CANONICAL_TOOL_NAMES).toHaveLength(21);
    expect(CANONICAL_TOOL_NAMES).toContain('research');
    expect(CANONICAL_TOOL_NAMES).toContain('repl');
    expect(CANONICAL_TOOL_NAMES).toContain('rsi');
    expect(RESEARCH_ACTIONS).toContain('candidates');
    expect(RESEARCH_ACTIONS).toContain('compare');
    expect(RESEARCH_ACTIONS).toContain('correlate');
    expect(RESEARCH_ACTIONS).toContain('machines');
    expect(RESEARCH_ACTIONS).toContain('jobs');
    expect(RESEARCH_ACTIONS).toContain('schedule');
    expect(RESEARCH_ACTIONS).not.toContain('queue');
    expect(RESEARCH_ACTIONS).not.toContain('watch');
    expect(RESEARCH_ACTIONS).toContain('dispatch');
    expect(RESEARCH_ACTIONS).toContain('cancel');
    expect(FLOW_EVENTS_PATH).toBe('/v1/flow/events');
    expect(researchTool.inputSchema.properties.action.enum).toEqual(
      expect.arrayContaining(['candidates', 'compare', 'correlate', 'machines', 'jobs', 'schedule', 'dispatch', 'cancel']),
    );
    expect(researchTool.description).toContain('/v1/science');
    expect(researchTool.description).toContain('/v1/flow');
    expect(researchTool.description).toContain('/v1/fleet');
    expect(researchTool.description).toContain('/v1/research');
    expect(researchTool.description).not.toContain('/v1/workflow');
    expect(researchTool.description).not.toContain('gpu-jobs');
    expect(researchTool.description).not.toContain('/v1/compute/fleet');
  });
});
