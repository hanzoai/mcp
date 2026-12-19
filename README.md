<p align="center"><img src=".github/hero.svg" alt="Hanzo MCP" width="880"></p>

# Hanzo MCP

[![Open in Hanzo](https://hanzo.app/badges/open-in-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=open) [![Edit with Hanzo](https://hanzo.app/badges/edit-with-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=edit) [![Deploy with Hanzo](https://hanzo.app/badges/deploy-with-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=deploy)

[![npm](https://img.shields.io/npm/v/hanzo?color=blue&label=hanzo)](https://www.npmjs.com/package/hanzo)
[![Protocol](https://img.shields.io/badge/MCP%20Protocol-2025--06--18-purple.svg)](https://modelcontextprotocol.io)
[![License](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)
[![Gateway](https://img.shields.io/badge/API-api.hanzo.ai-orange.svg)](https://api.hanzo.ai)

The official **Model Context Protocol (MCP)** server for coding agents, autonomous workflows, and tool orchestration. 

It exposes 260+ capabilities collapsed into high-efficiency action-routed tools over **stdio** or **HTTP/SSE** (`hanzo mcp -t sse`), plus native integration with the **Kai Agent Governance & Decision Engine**.

---

## Install

One install, any OS (Windows included):

```bash
npm i -g hanzo                      # or, on macOS/Linux: curl -fsSL https://hanzo.sh | sh
hanzo auth login                    # sign in
```

`npm i -g hanzo` installs a small launcher. Each native Rust binary is downloaded on
first use and its SHA-256 checked:

| Command | What it runs |
| :--- | :--- |
| `hanzo mcp` | this MCP server (native Rust `hanzo-mcp`) over stdio; `hanzo mcp -t sse` serves HTTP/SSE |
| `hanzo dev` | the [Hanzo Dev](https://github.com/hanzoai/dev) agent, with this server attached |
| `hanzo engine serve <model>` | local inference ([Hanzo Engine](https://github.com/hanzoai/engine)) |
| `hanzo` | a coding session |

The native server takes no `serve` subcommand (`hanzo mcp serve` is tolerated).

## Client Configuration

Nothing needs to be installed first: `npx -y hanzo mcp` fetches the launcher and the server.

### 1. Claude Code

```bash
claude mcp add --scope user hanzo -- npx -y hanzo mcp
claude mcp list
```

### 2. Codex

```bash
hanzo mcp install codex --dry-run
hanzo mcp install codex
hanzo mcp doctor
```

The installer pins the local `hanzo-mcp` executable with `--transport stdio`. It preserves existing tool filters, environment variables, explicit timeouts and disabled registrations. Reopen the client to discover new tools if it caches registrations. The native server also accepts the legacy `hanzo mcp stdio` launch command.

For one request from a terminal, pass one JSON object on stdin. The response is the same MCP result that a connected client receives. The call cannot approve a privileged request. For long-lived commands and interactive approvals use the stdio server.

```bash
hanzo mcp call research <<'JSON'
{"action":"queue","subaction":"fleet"}
JSON

hanzo mcp call research <<'JSON'
{"action":"queue","subaction":"worker","target":"node-a.local"}
JSON

hanzo mcp call research <<'JSON'
{"action":"queue","subaction":"wait","id":"JOB_ID","run_id":"RUN_ID","timeout_seconds":900}
JSON
```

The worker check reads one presence record, verifies the worker identity, and returns only recent heartbeat telemetry. A null event connection, version or busy field means the server gave no current value. The worker may still be online. A heartbeat by itself cannot verify job admission. Use `wait` for an individual workflow.

For a managed host, `target: "node-a.local"` and `target: "node-a"` both select the worker registered as `node-a`. A host ending in `.local` must have a single, unambiguous label. The client preserves explicitly scoped `org.worker` identifiers and never turns `any.local` into the shared queue.

Use the `id` and `runId` from a queue summary. A wait subscribes to workflow events before reading state. It reads again on a matching terminal signal or after reconnecting. On `terminal: false` the wait expired and the job may still be running. Resume with the same identifiers. A terminal state can indicate failure or cancellation. Check the state and the associated Research evidence before reporting success. The default wait is 900 seconds and the maximum is 3600 seconds. Set a shorter wait if the host has a shorter tool timeout.

### 3. Hanzo Dev (`hanzo dev`)

[Hanzo Dev](https://github.com/hanzoai/dev) ([dev.chat](https://dev.chat)) attaches this server by default:

```bash
hanzo dev
```

### 4. Cursor

Install automatically with `npx -y @hanzo/mcp install --cursor`, or add to `~/.cursor/mcp.json` (project `.cursor/mcp.json`):

```json
{
  "mcpServers": {
    "hanzo": {
      "command": "npx",
      "args": ["-y", "hanzo", "mcp"]
    }
  }
}
```

### 5. Windsurf

Install automatically with `npx -y @hanzo/mcp install --windsurf`, or add to `~/.codeium/windsurf/mcp_config.json`:

```json
{
  "mcpServers": {
    "hanzo": {
      "command": "npx",
      "args": ["-y", "hanzo", "mcp"]
    }
  }
}
```

### 6. Gemini CLI

Install automatically with `npx -y @hanzo/mcp install --gemini`, or add to `~/.gemini/settings.json`:

```json
{
  "mcpServers": {
    "hanzo": {
      "command": "npx",
      "args": ["-y", "hanzo", "mcp"]
    }
  }
}
```

### 7. VS Code

Install automatically with `npx -y @hanzo/mcp install --vscode`, or add to VS Code user `mcp.json` / workspace `.vscode/mcp.json`:

```json
{
  "servers": {
    "hanzo": {
      "type": "stdio",
      "command": "npx",
      "args": ["-y", "hanzo", "mcp"]
    }
  }
}
```

Once you have run `hanzo auth login`, the server uses that sign-in; set `HANZO_API_KEY`
in an `env` block only to override it.

### 8. Over Streamable HTTP / Hosted Endpoint

For local or remote Streamable HTTP deployments (`https://api.hanzo.ai/v1/mcp` or local server):

```bash
hanzo mcp -t sse --port 3333
# or with the TypeScript server (@hanzo/mcp):
npx -y @hanzo/mcp serve --transport http --port 3333
```

Health check is available at `GET /health` and JSON-RPC requests are served via `POST /` or `POST /v1/mcp`.

### 9. Choosing tools

Every tool schema the server lists is sent to the model on each turn. Serve only the ones you use:

```bash
claude mcp add --scope user hanzo -- npx -y hanzo mcp --tools fs,code,exec
```

Run `hanzo mcp --help` for every option (`--project-dir`, `--transport`, `--port`, `--tools`).

---

## Tool Catalog

Tool names and action schemas are the same in every runtime; [LLM.md](LLM.md) has the per-tool parity table:

| Group | Tools | Description |
| :--- | :--- | :--- |
| **core** | `fs`, `exec`, `code`, `git`, `fetch`, `workspace`, `ui` | File read/write, shell execution, AST code edits, git operations, HTTP calls, UI components. |
| **optional** | `think`, `memory`, `hanzo`, `plan`, `tasks`, `mode`, `gimp` | CoT scratchpads, semantic memory, Hanzo Cloud resource dispatch, task coordination, canvas. |
| **code intelligence** | `code_search`, `code_context`, `code_ask`, `code_index` | Dense vector code search, symbol index lookup, context graph resolution. |
| **tracker** | `tracker_boards`, `tracker_issues`, `tracker_create`, `tracker_update` | Visible engineering work items and live session status tracking on `hanzo.app`. |
| **coding** | `coding` (`start`, `progress`, `changes`, `artifacts`, `tree`, `blob`, `steer`, `merge`, `stop`) | Autonomous coding runs: a repo and a task in, a pushed branch out; a pull request when the work is ready (Rust runtime). |
| **kai (governance)** | `kai_decide`, `kai_choice`, `kai_score`, `kai_noul`, `kai_tool_select`, `kai_next_action`, `kai_command_guard`, `kai_injection_screen`, `kai_extract`, `kai_log_triage`, `kai_recover`, `kai_agent_step` | Typed policy evaluation, behavioral consistency benchmarking, command guards, failure recovery. The native server carries `kai_decide`; the rest are in the TypeScript server (below). |

### The `hanzo` Cloud Dispatcher

The unified `hanzo` tool gives agents access to all 2,400+ endpoints across the Hanzo Cloud platform:
- `resource`: Names the subsystem (e.g., `ai`, `studio`, `models`, `graph`, `iam`, `kms`, `billing`, `chain`, `network`).
- `action`: Names the operation. Calling with no action lists available operations.
- `args`: Arguments passed to the operation.

```json
{
  "resource": "ai",
  "action": "aiFrameGenerate",
  "args": {
    "model": "iro",
    "prompt": "A white canvas with a soft dot-grid, one dark rounded terminal showing a small diff, thin black contour lines flowing out of it, monochrome",
    "headline": "Describe the change.",
    "accent": "Dev ships it.",
    "layout": "split-left",
    "theme": "light"
  }
}
```

Subsequent edits (`aiFrameEdit` on `/v1/frame/edits`) redesign text, swap themes (`light`, `glass`, `dark`), reposition panels (`split-left`, `split-right`, `center-stack`), or patch composable `layers` in ~15ms with zero diffusion cost when `background_b64` is supplied, or re-run background diffusion (`qwen-image-edit`, `iro`) when `edit_background: true`.

### Kai Decision Primitives & Local Acceleration

Kai tools ask Hanzo's decision model typed questions (`POST /v1/decisions` on `https://api.hanzo.ai` or a local instance via `LOCAL_KAI_URL=http://127.0.0.1:8080`) and return calibrated probabilities and audit rationales:
Only `kai_decide` is in the native server; the others below are served by the TypeScript server.

- `kai_choice`: Multi-class categorical decision matching policy criteria.
- `kai_score`: Ordinal scoring and confidence assessment.
- `kai_noul`: Evaluates the probability that a behavioral statement holds true.
- `kai_command_guard`: Pre-execution command check (ALLOW, ASK, or DENY).
- `kai_injection_screen`: Prompt injection and jailbreak barrier.
- `kai_decide`: Batch evaluation of up to 100 questions in a single call.

See the [cookbook](cookbook/README.md) for 15+ runnable recipes.

---

## TypeScript server (`@hanzo/mcp`)

The TypeScript runtime is still published as [`@hanzo/mcp`](https://www.npmjs.com/package/@hanzo/mcp)
(Node 18+) for anyone who wants it specifically, e.g. for the `kai_*` governance tools the
[cookbook](cookbook/README.md) uses: `npx -y @hanzo/mcp serve`. Its own flags (`--core-only`,
`--disable-tools <names>`, `--enable-ui`, `--enable-desktop`, `--full-surface`) are listed by
`npx -y @hanzo/mcp serve --help`.

---

## Sibling Implementations

- **Python**: [`hanzo-mcp`](https://pypi.org/project/hanzo-mcp/) on PyPI, built from [`hanzoai/python-sdk`](https://github.com/hanzoai/python-sdk).
- **Rust**: the native server is [`rust/`](rust) in this repo (`hanzo mcp`); a native MCP client crate lives under [`hanzo-rs/sdk`](https://github.com/hanzo-rs/sdk).
- **Go**: High-throughput MCP provider under [`hanzo-go/sdk`](https://github.com/hanzo-go/sdk).

---

## Development & Testing

```bash
pnpm install
pnpm build
pnpm smoke    # runs smoke integration over stdio: initialize, tools/call, resources
```

---

## Company & Leadership

Hanzo AI is led by CEO **Antje Worring** and CTO **Zach Kelling**.

- **Antje Worring**: CEO ([LinkedIn](https://www.linkedin.com/in/antje-worring/) · [GitHub: zooqueen](https://github.com/zooqueen)) — corporate leadership, operations, ecosystem partnerships, and strategic execution.
- **Zach Kelling**: CTO ([LinkedIn](https://www.linkedin.com/in/zeekay/) · [GitHub: zeekay](https://github.com/zeekay)) — foundational architecture, engineering, systems, and open-source models.
- **Corporate Address**: 1 Ferry Building, San Francisco, CA 94105
- **Inquiries**: [dev@hanzo.ai](mailto:dev@hanzo.ai) · [support@hanzo.ai](mailto:support@hanzo.ai)

---

## License

MIT — see [LICENSE](LICENSE).


### Share a browser page through a private MCP tunnel

Run the tunnel client as the same OS user as the Hanzo browser extension. Set
its stdio command to the native MCP binary with the browser ID, tab ID, and
exact URL you want to share:

```sh
hanzo-mcp share --browser browser/device/chrome-1234 --tab tab-42 --url 'https://example.com/'
```

Use the local `browser` tool's `browsers` and `tabs` actions to find those IDs.
The tunnel exposes one tool, `read_shared_page`. It can read the chosen Chrome
tab while it displays the approved URL. Stop the tunnel to end access. Anyone
authorized to use the tunnel can read the shared page.

In ChatGPT, select the tunnel when adding a custom MCP server. Follow
[OpenAI's Secure MCP Tunnel setup](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels)
to create and restrict access to the tunnel.
