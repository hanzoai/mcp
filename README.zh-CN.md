<p align="center"><img src=".github/hero.svg" alt="Hanzo MCP" width="880"></p>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong></p>

# Hanzo MCP

[![Open in Hanzo](https://hanzo.app/badges/open-in-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=open) [![Edit with Hanzo](https://hanzo.app/badges/edit-with-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=edit) [![Deploy with Hanzo](https://hanzo.app/badges/deploy-with-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=deploy)

[![npm](https://img.shields.io/npm/v/hanzo?color=blue&label=hanzo)](https://www.npmjs.com/package/hanzo)
[![Protocol](https://img.shields.io/badge/MCP%20Protocol-2025--06--18-purple.svg)](https://modelcontextprotocol.io)
[![License](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)
[![Gateway](https://img.shields.io/badge/API-api.hanzo.ai-orange.svg)](https://api.hanzo.ai)

面向编码智能体（coding agents）、自主工作流（autonomous workflows）与工具编排（tool orchestration）的官方 **Model Context Protocol (MCP)** 服务器。

它将 260 多项能力收敛为高效率的按动作路由（action-routed）工具，支持通过 **stdio** 或 **HTTP/SSE**（`hanzo mcp -t sse`）运行，并原生集成 **Kai Agent Governance & Decision Engine**（Kai 智能体治理与决策引擎）。

---

## Install

一次安装，全操作系统通用（含 Windows）：

```bash
npm i -g hanzo                      # or, on macOS/Linux: curl -fsSL https://hanzo.sh | sh
hanzo auth login                    # sign in
```

`npm i -g hanzo` 会安装一个轻量启动器。各个原生 Rust 二进制文件会在首次使用时自动下载并校验其 SHA-256：

| Command | What it runs |
| :--- | :--- |
| `hanzo mcp` | 本 MCP 服务器（原生 Rust `hanzo-mcp`），默认通过 stdio 运行；`hanzo mcp -t sse` 提供 HTTP/SSE 服务 |
| `hanzo dev` | 挂载了本服务器的 [Hanzo Dev](https://github.com/hanzoai/dev) 智能体 |
| `hanzo engine serve <model>` | 本地推理服务（[Hanzo Engine](https://github.com/hanzoai/engine)） |
| `hanzo` | 启动交互式编码会话 |

原生服务器不需要 `serve` 子命令（但兼容 `hanzo mcp serve`）。

## Client Configuration

无需预先安装任何依赖：`npx -y hanzo mcp` 会自动拉取启动器与服务器。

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

[Hanzo Dev](https://github.com/hanzoai/dev)（[dev.chat](https://dev.chat)）默认自动挂载本服务器：

```bash
hanzo dev
```

### 4. Cursor

使用 `npx -y @hanzo/mcp install --cursor` 自动安装，或添加到 `~/.cursor/mcp.json`（项目级为 `.cursor/mcp.json`）：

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

使用 `npx -y @hanzo/mcp install --windsurf` 自动安装，或添加到 `~/.codeium/windsurf/mcp_config.json`：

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

使用 `npx -y @hanzo/mcp install --gemini` 自动安装，或添加到 `~/.gemini/settings.json`：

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

使用 `npx -y @hanzo/mcp install --vscode` 自动安装，或添加到 VS Code 用户级 `mcp.json` / 工作区 `.vscode/mcp.json`：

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

运行 `hanzo auth login` 后，服务器会自动使用该登录凭证；仅在需要覆盖默认凭证时才在 `env` 块中设置 `HANZO_API_KEY`。

### 8. Over Streamable HTTP / Hosted Endpoint

适用于本地或远程 Streamable HTTP 部署（`https://api.hanzo.ai/v1/mcp` 或本地服务器）：

```bash
hanzo mcp -t sse --port 3333
# or with the TypeScript server (@hanzo/mcp):
npx -y @hanzo/mcp serve --transport http --port 3333
```

健康检查端点为 `GET /health`，JSON-RPC 请求通过 `POST /` 或 `POST /v1/mcp` 提供服务。

### 9. Choosing tools

服务器列出的每个工具 Schema 都会在每一轮对话中发送给模型。建议仅启用你实际需要的工具：

```bash
claude mcp add --scope user hanzo -- npx -y hanzo mcp --tools fs,code,exec
```

运行 `hanzo mcp --help` 查看全部可用参数（`--project-dir`、`--transport`、`--port`、`--tools`）。

---

## Tool Catalog

所有运行时中的工具名称与动作 Schema 完全一致；每个工具的详细对齐表请参阅 [LLM.md](LLM.md)：

| Group | Tools | Description |
| :--- | :--- | :--- |
| **core** | `fs`, `exec`, `code`, `git`, `fetch`, `workspace`, `ui` | 文件读写、Shell 执行、AST 代码编辑、Git 操作、HTTP 请求、UI 组件。 |
| **optional** | `think`, `memory`, `hanzo`, `plan`, `tasks`, `mode`, `gimp` | 思维链草稿本、语义记忆、Hanzo Cloud 资源调度、任务协同、画布工具。 |
| **code intelligence** | `code_search`, `code_context`, `code_ask`, `code_index` | 稠密向量代码搜索、符号索引查询、上下文图谱解析。 |
| **tracker** | `tracker_boards`, `tracker_issues`, `tracker_create`, `tracker_update` | 在 `hanzo.app` 上进行可视化工程任务管理与实时会话状态追踪。 |
| **coding** | `coding` (`start`, `progress`, `changes`, `artifacts`, `tree`, `blob`, `steer`, `merge`, `stop`) | 自主编码运行：输入仓库与任务，输出推送分支；完成后可直接创建 Pull Request（Rust 运行时）。 |
| **kai (governance)** | `kai_decide`, `kai_choice`, `kai_score`, `kai_noul`, `kai_tool_select`, `kai_next_action`, `kai_command_guard`, `kai_injection_screen`, `kai_extract`, `kai_log_triage`, `kai_recover`, `kai_agent_step` | 类型化策略评估、行为一致性基准测试、命令守卫、故障恢复。原生服务器内置 `kai_decide`，其余工具位于下方的 TypeScript 服务器中。 |

### The `hanzo` Cloud Dispatcher

统一的 `hanzo` 工具让智能体能够访问 Hanzo Cloud 平台的全部 2,400+ 个端点：
- `resource`：指定子系统名称（例如 `ai`、`studio`、`models`、`graph`、`iam`、`kms`、`billing`、`chain`、`network`）。
- `action`：指定操作名称。不传 action 调用时会列出所有可用操作。
- `args`：传递给该操作的参数。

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

后续编辑（`/v1/frame/edits` 上的 `aiFrameEdit`）可在提供 `background_b64` 时以约 15ms、零扩散成本重排文本、切换主题（`light`、`glass`、`dark`）、调整面板布局（`split-left`、`split-right`、`center-stack`）或修补可组合图层（`layers`）；当设置 `edit_background: true` 时则会重新运行背景扩散（`qwen-image-edit`、`iro`）。

### Kai Decision Primitives & Local Acceleration

Kai 工具向 Hanzo 决策模型发送类型化问题（请求 `https://api.hanzo.ai` 上的 `POST /v1/decisions`，或通过 `LOCAL_KAI_URL=http://127.0.0.1:8080` 请求本地实例），并返回经过校准的概率与审计依据：
原生服务器仅包含 `kai_decide`，以下其余工具由 TypeScript 服务器提供。

- `kai_choice`：符合策略标准的多分类决策。
- `kai_score`：序数评分与置信度评估。
- `kai_noul`：评估某项行为陈述成立的概率。
- `kai_command_guard`：命令执行前安全检查（ALLOW、ASK 或 DENY）。
- `kai_injection_screen`：提示词注入与越狱防护屏障。
- `kai_decide`：单次调用批量评估最多 100 个问题。

请参阅 [cookbook](cookbook/README.md) 获取 15+ 个可直接运行的示例配方。

---

## TypeScript server (`@hanzo/mcp`)

TypeScript 运行时仍作为 [`@hanzo/mcp`](https://www.npmjs.com/package/@hanzo/mcp)（Node 18+）发布，供需要使用 [cookbook](cookbook/README.md) 中 `kai_*` 治理工具的用户使用：`npx -y @hanzo/mcp serve`。其专属标志（`--core-only`、`--disable-tools <names>`、`--enable-ui`、`--enable-desktop`、`--full-surface`）可通过 `npx -y @hanzo/mcp serve --help` 查看。

---

## Sibling Implementations

- **Python**：PyPI 上的 [`hanzo-mcp`](https://pypi.org/project/hanzo-mcp/)，构建自 [`hanzoai/python-sdk`](https://github.com/hanzoai/python-sdk)。
- **Rust**：原生服务器位于本仓库的 [`rust/`](rust) 目录（`hanzo mcp`）；原生 MCP 客户端 crate 位于 [`hanzo-rs/sdk`](https://github.com/hanzo-rs/sdk)。
- **Go**：高吞吐量 MCP 提供程序位于 [`hanzo-go/sdk`](https://github.com/hanzo-go/sdk)。

---

## Development & Testing

```bash
pnpm install
pnpm build
pnpm smoke    # runs smoke integration over stdio: initialize, tools/call, resources
```

---

## Company & Leadership

Hanzo AI 由首席执行官（CEO）**Antje Worring** 与首席技术官（CTO）**Zach Kelling** 领导。

- **Antje Worring**：CEO（[LinkedIn](https://www.linkedin.com/in/antje-worring/) · [GitHub: zooqueen](https://github.com/zooqueen)）— 负责企业领导、运营管理、生态合作伙伴关系与战略执行。
- **Zach Kelling**：CTO（[LinkedIn](https://www.linkedin.com/in/zeekay/) · [GitHub: zeekay](https://github.com/zeekay)）— 负责基础架构、工程体系、系统研发与开源模型。
- **所在地**：San Francisco, CA
- **联系邮箱**：[dev@hanzo.ai](mailto:dev@hanzo.ai) · [support@hanzo.ai](mailto:support@hanzo.ai)

---

## License

MIT — 详见 [LICENSE](LICENSE)。


### Share a browser page through a private MCP tunnel

以与 Hanzo 浏览器扩展相同的操作系统用户身份运行隧道客户端。将其 stdio 命令设置为原生 MCP 二进制文件，并指定浏览器 ID、标签页 ID 以及你希望共享的精确 URL：

```sh
hanzo-mcp share --browser browser/device/chrome-1234 --tab tab-42 --url 'https://example.com/'
```

使用本地 `browser` 工具的 `browsers` 和 `tabs` 动作查找这些 ID。该隧道仅暴露一个工具 `read_shared_page`：当所选 Chrome 标签页显示已批准的 URL 时，它可以读取该页面内容。停止隧道即可终止访问权限。任何获权使用该隧道的用户均可读取该共享页面。

在 ChatGPT 中添加自定义 MCP 服务器时选择该隧道即可。请按照 [OpenAI 的安全 MCP 隧道设置指南](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels) 创建并限制对该隧道的访问。
