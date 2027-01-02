/**
 * `who`: the sessions of one organization that are here. `who.json` is a copy of
 * `schema/who.json`, which defines the tool; rust/src/tools/who_tool.rs and the Python server do
 * the same. Each session keeps its own card on the bus (`msg.ts`); this reads them.
 */

import { Tool, ToolResult } from '../types/index.js';
import { envelope, seat, who } from './msg.js';
import schema from './who.json';

export const whoTool: Tool = {
  name: schema.name,
  description: schema.description,
  inputSchema: schema.inputSchema as Tool['inputSchema'],
  handler: (): Promise<ToolResult> => envelope('who', async () => ({ self: await seat.join(), who: await who() })),
};
