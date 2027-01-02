<p align="center"><img src=".github/hero.svg" alt="Hanzo MCP" width="880"></p>

<p align="center"><a href="README.md">English</a> · <strong>한국어</strong></p>

# Hanzo MCP

[![Open in Hanzo](https://hanzo.app/badges/open-in-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=open) [![Edit with Hanzo](https://hanzo.app/badges/edit-with-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=edit) [![Deploy with Hanzo](https://hanzo.app/badges/deploy-with-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=deploy)

[![npm](https://img.shields.io/npm/v/hanzo?color=blue&label=hanzo)](https://www.npmjs.com/package/hanzo)
[![Protocol](https://img.shields.io/badge/MCP%20Protocol-2025--06--18-purple.svg)](https://modelcontextprotocol.io)
[![License](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)
[![Gateway](https://img.shields.io/badge/API-api.hanzo.ai-orange.svg)](https://api.hanzo.ai)

코딩 에이전트, 자율 워크플로, 도구 오케스트레이션을 위한 공식 **Model Context Protocol (MCP)** 서버입니다.

260개 이상의 기능을 고효율 액션 라우팅(action-routed) 도구로 통합하여 **stdio** 또는 **HTTP/SSE**(`hanzo mcp -t sse`)를 통해 제공하며, **Kai Agent Governance & Decision Engine**과의 네이티브 통합을 지원합니다.

---

## Install

한 번의 설치로 모든 OS(Windows 포함)에서 사용할 수 있습니다:

```bash
npm i -g hanzo                      # or, on macOS/Linux: curl -fsSL https://hanzo.sh | sh
hanzo auth login                    # sign in
```

`npm i -g hanzo`는 경량 런처를 설치합니다. 각 네이티브 Rust 바이너리는 최초 실행 시 다운로드되며 SHA-256 해시가 검증됩니다:

| Command | What it runs |
| :--- | :--- |
| `hanzo mcp` | stdio를 통해 실행되는 본 MCP 서버(네이티브 Rust `hanzo-mcp`). `hanzo mcp -t sse`는 HTTP/SSE를 제공합니다 |
| `hanzo dev` | 본 서버가 기본 연결된 [Hanzo Dev](https://github.com/hanzoai/dev) 에이전트 |
| `hanzo engine serve <model>` | 로컬 추론 서버 ([Hanzo Engine](https://github.com/hanzoai/engine)) |
| `hanzo` | 대화형 코딩 세션 |

네이티브 서버는 별도의 `serve` 하위 명령어가 필요하지 않습니다(`hanzo mcp serve`도 호환됩니다).

## Client Configuration

사전 설치 없이도 `npx -y hanzo mcp`가 런처와 서버를 자동으로 가져옵니다.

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

[Hanzo Dev](https://github.com/hanzoai/dev)([dev.chat](https://dev.chat))는 본 서버를 기본으로 연결합니다:

```bash
hanzo dev
```

### 4. Cursor

`npx -y @hanzo/mcp install --cursor`로 자동 설치하거나, `~/.cursor/mcp.json`(프로젝트는 `.cursor/mcp.json`)에 추가합니다:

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

`npx -y @hanzo/mcp install --windsurf`로 자동 설치하거나, `~/.codeium/windsurf/mcp_config.json`에 추가합니다:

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

`npx -y @hanzo/mcp install --gemini`로 자동 설치하거나, `~/.gemini/settings.json`에 추가합니다:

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

`npx -y @hanzo/mcp install --vscode`로 자동 설치하거나, VS Code 사용자 `mcp.json` / 워크스페이스 `.vscode/mcp.json`에 추가합니다:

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

`hanzo auth login`을 실행하면 서버가 해당 로그인 세션을 자동으로 사용합니다. 이를 재정의하려는 경우에만 `env` 블록에 `HANZO_API_KEY`를 설정하세요.

### 8. Over Streamable HTTP / Hosted Endpoint

로컬 또는 원격 Streamable HTTP 배포(`https://api.hanzo.ai/v1/mcp` 또는 로컬 서버)의 경우:

```bash
hanzo mcp -t sse --port 3333
# or with the TypeScript server (@hanzo/mcp):
npx -y @hanzo/mcp serve --transport http --port 3333
```

헬스 체크는 `GET /health`에서 제공되며, JSON-RPC 요청은 `POST /` 또는 `POST /v1/mcp`로 처리됩니다.

### 9. Choosing tools

서버가 노출하는 모든 도구 스키마는 매 턴마다 모델로 전송됩니다. 실제로 사용하는 도구만 선택해 제공하는 것이 좋습니다:

```bash
claude mcp add --scope user hanzo -- npx -y hanzo mcp --tools fs,code,exec
```

모든 옵션(`--project-dir`, `--transport`, `--port`, `--tools`)은 `hanzo mcp --help`로 확인할 수 있습니다.

---

## Tool Catalog

도구 이름과 액션 스키마는 모든 런타임에서 동일합니다. 도구별 상세 호환성 표는 [LLM.md](LLM.md)를 참고하세요:

| Group | Tools | Description |
| :--- | :--- | :--- |
| **core** | `fs`, `exec`, `code`, `git`, `fetch`, `workspace`, `ui` | 파일 읽기/쓰기, 셸 실행, AST 코드 편집, Git 작업, HTTP 호출, UI 컴포넌트. |
| **optional** | `think`, `memory`, `hanzo`, `plan`, `tasks`, `mode`, `gimp` | CoT 스크래치패드, 시맨틱 메모리, Hanzo Cloud 리소스 디스패치, 작업 조율, 캔버스. |
| **code intelligence** | `code_search`, `code_context`, `code_ask`, `code_index` | 고밀도 벡터 코드 검색, 심볼 인덱스 조회, 컨텍스트 그래프 해석. |
| **tracker** | `tracker_boards`, `tracker_issues`, `tracker_create`, `tracker_update` | `hanzo.app`의 가시적 엔지니어링 작업 항목 및 실시간 세션 상태 추적. |
| **coding** | `coding` (`start`, `progress`, `changes`, `artifacts`, `tree`, `blob`, `steer`, `merge`, `stop`) | 자율 코딩 실행: 저장소와 작업을 입력받아 브랜치를 푸시하고 준비가 완료되면 Pull Request를 생성합니다(Rust 런타임). |
| **kai (governance)** | `kai_decide`, `kai_choice`, `kai_score`, `kai_noul`, `kai_tool_select`, `kai_next_action`, `kai_command_guard`, `kai_injection_screen`, `kai_extract`, `kai_log_triage`, `kai_recover`, `kai_agent_step` | 타입 기반 정책 평가, 행동 일관성 벤치마킹, 명령어 가드, 장애 복구. 네이티브 서버는 `kai_decide`를 포함하며, 나머지는 아래 TypeScript 서버에서 제공됩니다. |

### The `hanzo` Cloud Dispatcher

통합 `hanzo` 도구를 통해 에이전트는 Hanzo Cloud 플랫폼의 2,400개 이상 엔드포인트에 접근할 수 있습니다:
- `resource`: 하위 시스템 이름(예: `ai`, `studio`, `models`, `graph`, `iam`, `kms`, `billing`, `chain`, `network`).
- `action`: 작업 이름. action 없이 호출하면 사용 가능한 작업 목록을 반환합니다.
- `args`: 해당 작업에 전달할 인자.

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

후속 편집(`/v1/frame/edits`의 `aiFrameEdit`)은 `background_b64`가 제공될 때 확산 비용 없이 약 15ms 내에 텍스트 재설계, 테마 전환(`light`, `glass`, `dark`), 패널 재배치(`split-left`, `split-right`, `center-stack`), 또는 조합 가능한 `layers` 패치를 수행하며, `edit_background: true`일 때는 배경 확산(`qwen-image-edit`, `iro`)을 다시 실행합니다.

### Kai Decision Primitives & Local Acceleration

Kai 도구는 Hanzo의 의사결정 모델(`https://api.hanzo.ai`의 `POST /v1/decisions` 또는 `LOCAL_KAI_URL=http://127.0.0.1:8080` 로컬 인스턴스)에 타입화된 질문을 보내고 보정된 확률과 감사 근거를 반환합니다:
네이티브 서버에는 `kai_decide`만 포함되어 있으며, 아래의 나머지 도구는 TypeScript 서버에서 제공됩니다.

- `kai_choice`: 정책 기준에 부합하는 다중 클래스 범주형 의사결정.
- `kai_score`: 순서형 점수 산출 및 신뢰도 평가.
- `kai_noul`: 특정 행동 진술이 참일 확률을 평가.
- `kai_command_guard`: 실행 전 명령어 보안 검사(ALLOW, ASK, 또는 DENY).
- `kai_injection_screen`: 프롬프트 인젝션 및 탈옥 방어 장벽.
- `kai_decide`: 단일 호출로 최대 100개의 질문을 일괄 평가.

15개 이상의 실행 가능한 레시피는 [cookbook](cookbook/README.md)을 참고하세요.

---

## TypeScript server (`@hanzo/mcp`)

TypeScript 런타임은 [cookbook](cookbook/README.md)에서 사용하는 `kai_*` 거버넌스 도구 등이 필요한 사용자를 위해 [`@hanzo/mcp`](https://www.npmjs.com/package/@hanzo/mcp)(Node 18+) 패키지로 계속 배포됩니다(`npx -y @hanzo/mcp serve`). 전용 플래그(`--core-only`, `--disable-tools <names>`, `--enable-ui`, `--enable-desktop`, `--full-surface`)는 `npx -y @hanzo/mcp serve --help`로 확인할 수 있습니다.

---

## Sibling Implementations

- **Python**: [`hanzoai/python-sdk`](https://github.com/hanzoai/python-sdk)에서 빌드되어 PyPI에 배포되는 [`hanzo-mcp`](https://pypi.org/project/hanzo-mcp/).
- **Rust**: 네이티브 서버는 이 저장소의 [`rust/`](rust) 디렉터리(`hanzo mcp`)에 있으며, 네이티브 MCP 클라이언트 크레이트는 [`hanzo-rs/sdk`](https://github.com/hanzo-rs/sdk)에 있습니다.
- **Go**: [`hanzo-go/sdk`](https://github.com/hanzo-go/sdk)에서 제공되는 고처리량 MCP 프로바이더.

---

## Development & Testing

```bash
pnpm install
pnpm build
pnpm smoke    # runs smoke integration over stdio: initialize, tools/call, resources
```

---

## Company & Leadership

Hanzo AI는 CEO **Antje Worring**과 CTO **Zach Kelling**이 이끌고 있습니다.

- **Antje Worring**: CEO ([LinkedIn](https://www.linkedin.com/in/antje-worring/) · [GitHub: zooqueen](https://github.com/zooqueen)) — 기업 리더십, 운영, 생태계 파트너십 및 전략적 실행.
- **Zach Kelling**: CTO ([LinkedIn](https://www.linkedin.com/in/zeekay/) · [GitHub: zeekay](https://github.com/zeekay)) — 핵심 아키텍처, 엔지니어링, 시스템 및 오픈소스 모델.
- **위치**: San Francisco, CA
- **문의**: [dev@hanzo.ai](mailto:dev@hanzo.ai) · [support@hanzo.ai](mailto:support@hanzo.ai)

---

## License

MIT — 자세한 내용은 [LICENSE](LICENSE)를 참고하세요.


### Share a browser page through a private MCP tunnel

Hanzo 브라우저 확장 프로그램과 동일한 OS 사용자로 터널 클라이언트를 실행하세요. stdio 명령어를 네이티브 MCP 바이너리로 설정하고 공유할 브라우저 ID, 탭 ID, 정확한 URL을 지정합니다:

```sh
hanzo-mcp share --browser browser/device/chrome-1234 --tab tab-42 --url 'https://example.com/'
```

로컬 `browser` 도구의 `browsers` 및 `tabs` 액션을 사용하여 해당 ID를 확인할 수 있습니다. 터널은 단일 도구인 `read_shared_page`를 노출하며, 선택된 Chrome 탭이 승인된 URL을 표시하는 동안에만 페이지를 읽을 수 있습니다. 접근을 종료하려면 터널을 중지하세요. 터널 사용 권한이 있는 모든 사용자는 공유된 페이지를 읽을 수 있습니다.

ChatGPT에서 커스텀 MCP 서버를 추가할 때 해당 터널을 선택하세요. 터널 생성 및 접근 제한 방법은 [OpenAI의 Secure MCP Tunnel 설정 가이드](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels)를 따르세요.
