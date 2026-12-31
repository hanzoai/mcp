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
codex mcp add hanzo -- npx -y hanzo mcp
```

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
| **optional** | `think`, `memory`, `hanzo`, `plan`, `mode`, `gimp` | CoT scratchpads, semantic memory, the Hanzo Cloud door, planning, canvas. |
| **code intelligence** | `code_search`, `code_context`, `code_ask`, `code_index` | Dense vector code search, symbol index lookup, context graph resolution. |

### `hanzo`: the door to Hanzo Cloud

```json
{"action": "list"}
{"action": "describe", "svc": "ai"}
{"action": "call", "svc": "iam", "verb": "whoami"}
```

`describe` with a `verb` shows its input and output. A stream op streams; a job answers `{id}`.

---

## TypeScript server (`@hanzo/mcp`)

The TypeScript runtime is still published as [`@hanzo/mcp`](https://www.npmjs.com/package/@hanzo/mcp)
(Node 18+) for anyone who wants it specifically: `npx -y @hanzo/mcp serve`. Its own flags (`--core-only`,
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
- **Location**: San Francisco, CA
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
