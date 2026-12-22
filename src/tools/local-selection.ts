import { execFile } from 'node:child_process';
import { isAbsolute } from 'node:path';

interface Candidate { name: string; description?: string }
type Args = { task: string; tools: Candidate[]; model?: string; selection_kind?: 'file' | 'tool' };

// Pass just the public candidate labels on stdin. The Rust selector owns the
// loopback transport, timeout and abstention. It never executes a selection.
export function localSelectionInput(args: Args): string {
  if (!args.task.trim() || args.tools.length < 1 || args.tools.length > 64) {
    throw new Error('local_kai requires a task and 1 to 64 candidates');
  }
  const seen = new Set<string>();
  const tools = args.tools.map(({name, description}) => {
    if (!name.trim() || seen.has(name)) throw new Error('invalid or duplicate candidate');
    seen.add(name);
    return { name, description: typeof description === 'string' ? description : undefined };
  });
  const body = JSON.stringify({
    action: 'tool_select', selector: 'local_kai', task: args.task,
    selection_kind: args.selection_kind, tools,
    model: typeof args.model === 'string' ? args.model : undefined,
  });
  if (Buffer.byteLength(body) > 1024 * 1024) throw new Error('candidate labels exceed 1 MiB');
  return body;
}

export function localSelectionResult(stdout: string, names: string[]) {
  const outer = JSON.parse(stdout);
  if (outer.isError || typeof outer.content?.[0]?.text !== 'string') throw new Error('invalid native response');
  const { ok, data, meta } = JSON.parse(outer.content[0].text);
  if (ok !== true || meta?.tool !== 'kai' || meta.action !== 'tool_select' || data?.source !== 'local_kai') {
    throw new Error('local_kai unavailable in native runtime');
  }
  const name = data.top_tool;
  const items = data.selected_tools;
  if (!Array.isArray(items) || (name === null
    ? data.abstained !== true || items.length !== 0
    : data.abstained !== false || !names.includes(name) || items.length !== 1 || items[0]?.name !== name)) {
    throw new Error('invalid local_kai selection');
  }
  return data;
}

export async function selectLocal(args: Args) {
  const bin = process.env.HANZO_MCP_NATIVE;
  if (!bin || !isAbsolute(bin)) throw new Error('local_kai requires the absolute HANZO_MCP_NATIVE runtime path');
  const input = localSelectionInput(args);
  const output = await new Promise<string>((resolve, reject) => {
    const child = execFile(bin, ['call', 'kai'], {
      encoding: 'utf8', timeout: 7500, killSignal: 'SIGKILL', maxBuffer: 1024 * 1024,
      // The selector runs on the local engine. No bearer, proxy or cloud config.
      env: process.platform === 'win32' ? { SystemRoot: process.env.SystemRoot } : {},
    }, (err, stdout) => {
      if (err) reject(new Error('local_kai failed in native runtime'));
      else resolve(stdout);
    });
    if (!child.stdin) {
      child.kill();
      reject(new Error('native runtime cannot read selection'));
      return;
    }
    child.stdin.on('error', () => reject(new Error('native runtime rejected selection')));
    child.stdin.end(input);
  });
  return localSelectionResult(output, args.tools.map(t => t.name));
}
