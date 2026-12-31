# LLM.md — hanzoai/mcp

Guidance for AI agents working in this repo.

## Executive Leadership & Co-CEOs
- **Co-CEOs**: Hanzo AI is co-led by **Antje Worring** and **Zach Kelling**.
  - **Antje Worring**: Co-CEO ([LinkedIn](https://www.linkedin.com/in/antje-worring/) · [GitHub: zooqueen](https://github.com/zooqueen)) — corporate leadership, operations, ecosystem partnerships, and strategic execution.
  - **Zach Kelling**: Co-CEO & Founding CTO ([LinkedIn](https://www.linkedin.com/in/zeekay/) · [GitHub: zeekay](https://github.com/zeekay)) — foundational architecture, engineering, systems, and open-source models.
- **Location**: `San Francisco, CA` (do not share street addresses publicly).

## What this is
The Rust and TypeScript servers advertise the same 16 HIP-0300 tools. Both accept `exec` as a silent alias for `shell` on the default surface.

1. `fs` — Local filesystem & native `tgrep` trigram search (`read`, `write`, `edit`, `apply_patch`, `patch`, `list`, `tree`, `search_text`, `stat`, `mkdir`, `rm`, `mv`, `cp`)
2. `shell` — Process execution, classified shell policy, background jobs & package runners (`exec`, `ps`, `logs`, `kill`, `wait`, `npx`, `uvx`)
3. `repl` — Persistent stateful multi-language workspace REPL (`lang: "py" | "ts" | "js" | "rs" | "go" | "cpp" | "sh"`, default `"py"`, rejecting `"p"`)
4. `code` — AST symbols, LSP, refactoring, JSON queries & Cloud RAG (`symbols`, `outline`, `definition`, `references`, `diagnostics`, `rename`, `refactor`, `lsp`, `jq`, `search`, `context`, `ask`, `index`)
5. `git` — Git operations (`status`, `diff`, `log`, `commit`, `branch`, `checkout`, `blame`, `stash`, `worktree`)
6. `fetch` — HTTP requests, live web search, web reader & multimodal vision (`get`, `request`, `search`, `read`, `vision`)
7. `workspace` — Project discovery, roots, config, mode & host system info (`detect`, `projects`, `config`, `system`, `mode`, `version`)
8. `browser` — Web browser & CDP automation over ZAP (`navigate`, `snapshot`, `click`, `type`, `screenshot`, `evaluate`, `cdp`)
9. `computer` — The desktop through one engine, plus GIMP image scripting. TypeScript hands every action to the installed native `hanzo-mcp` over stdio; the Rust tool alone decides what goes to the holder of the seat (`desktop/<host>/computer` on the ZAP router: status, history, ask, goals, stop, answer, terminals, read, send, start) and does the rest itself. Its input schema is `src/tools/computer.json`
10. `ui` — `@hanzo/ui` & `@hanzo/gui` component registry (`search`, `get`, `blocks`, `install`, `tokens`)
11. `think` — Structured reasoning, multi-voice consensus, LLM & sub-agent delegation (`think`, `critic`, `consensus`, `llm`, `query`, `models`, `limits`, `feedback`, `agent`)
12. `plan` — Execution plans, steps and tasks (`create`, `update`, `get`, `list`, `complete`)
13. `memory` — Persistent memory & recall (`store`, `recall`, `search`, `list`, `delete`)
14. `rsi` — Pure-Rust `hanzo-rsi` Recursive Self-Improvement toolkit enforcing HIP-0369 §14 immutable safety boundaries (`corpus`, `probe`, `edit`, `quant`, `memory`, `harness`, `eval`)
15. `skills` — Hanzo Skills catalog (`https://hanzoskills.com/search.json` + `/skills/<slug>/SKILL.md` + `/v1/tool/skills` -> `~/.agents/skills/<slug>/SKILL.md`: `search`, `detect`, `get`, `install`, `list`; the public catalogue answers with no credential, signed in the org's `/v1/tool/skills` is listed ahead of it, a 401 on the org call leaves the public answer and adds `notice: signed out — sign in`)
16. `hanzo` — the door to Hanzo Cloud (`list`, `describe`, `call`)

Silent `tools/call` aliases (`code_search`, `web_search`, `llm`, `npx`, `uvx`, `jq`, `cdp`, `gimp`, `lsp`, `refactor`, `config`, `system`, `mode`, `agent`, ...) stay out of `tools/list`.

On Linux a window is read from one AT-SPI `Cache.GetItems` per application; an
object the reply lacks, or whose listed children fall short of its count, is asked on its
own, and only what is on the screen is asked where it is. `rust/computer/src/linux/fake.rs`
serves an application over a socket pair, so tests count calls without a desktop.

## Goals — long work on the desktop

`brain::Goal` (rust/autopilot) is the one record of a request: parts, state, steps, wait. `memory::Store::keep`
saves it on every change; `pilot/goals.rs` schedules them. `computer` actions `ask`, `goals`, `stop`, `answer` reach
the seat holder over zapd.

Benchmarks: `cargo bench -p hanzo-autopilot`, one with `--bench tasks`. Each raises what it needs (`benches/support/stage.rs`
is a desktop of its own), asks the model hanzod has loaded and loads none, and writes under `target/tmp/results`.

An agent stopped at a usage limit is `State::Waiting` with a `Limit`. In Autopilot `pilot/rest.rs` picks the menu option
that waits, and sends `continue` when the limit lifts if the terminal still shows what it did.

## `hanzo` — the door

`rust/src/tools/hanzo_tool.rs`, `src/tools/unified/hanzo.ts`. `list` reads `GET /v1`; `describe svc` reads
`GET /v1/<svc>`, with `verb` one op's `in` and `out`; `call svc verb args` runs it. A unary or job op goes through
cloud's `/v1/mcp`, which applies the agent-surface refusal; a stream is checked with `describe` there, then read
from its REST href. A job answers `{id}`. Errors are `{code, why}`. A service that reads its own root publishes no
index, so its op is addressed as `<svc>.<verb>`, or by the verb where that is a whole id.

`iam` `whoami` and `use` are answered locally (`use` is this process only). `as` names an identity and `org` is sent
as `X-Org-Id`. `provider` and `connection` calls go through the broker's checks before any request. Rust also
answers `broker` (which takes no `as`) and hanzod's `node`, `ledger`, `mine`, `share` and `contribution`; a local
name is never a cloud svc.

### Credentials

`HANZO_API_KEY`, else the person's login read as `hanzo auth token` from the `hanzo` beside the binary or at
`~/.local/bin/hanzo`, never one off PATH. No token is held or copied: the CLI owns sign-in and refresh, and a
named identity (`--as`) is always the login's. A 401 is `signed out — sign in` (`SIGNED_OUT`).
The Rust reader is `rust/src/hanzo_api.rs`, the TypeScript one `src/tools/hanzo-auth.ts`.

## `broker` — local signed tools and consented connections (Rust)

`call svc=broker` (`rust/src/broker/`, hanzoai/mcp#72; full write-up `docs/broker.md`).
One-click install of a signed local MCP server, run with no network and no inherited
environment, called only with a person's grant, and connections to outside accounts held by
Hanzo Cloud's `provider` broker so no token reaches this machine. Every decision is a receipt on
a hash-chained `~/.hanzo/broker/audit.jsonl`.

It implements, never restates: HIP-1335's listing manifest (plus a proposed amendment:
`artifact.files`, an `mcp` block, a detached ed25519 signature) and its one permission
vocabulary; HIP-1471's canonical form (RFC 8785, `broker/jcs.rs`, checked against its digest
vectors), modes (`local` default, `hybrid`, `sovereign`, `cloud`), secret declarations and
"disable, don't fail"; HIP-0136 secret paths. A grant is for one agent and one release.
Sandbox (Linux): user + net + mount namespaces, broker state and home hidden, package
read-only. Consent (`approve`, `deny`, `trust`, `untrust`, `mode`, `revoke`, `uninstall`,
`disconnect`) is the person's `hanzo-mcp broker` command only: the classifier denies it to
`exec`, and the fs tool refuses writes under `~/.hanzo/{broker,trust,tools}`. That binds an
agent without `exec`; one with `exec` can still forge consent as the OS user (`docs/broker.md`,
"Not done here"). The agent is `HANZO_AGENT_ID` of
the process, never an argument. Not in TypeScript. Tests: `rust/tests/test_broker*.rs`,
`test_canonical_json.rs`.

## Native search, the exec verdict, and a lean surface (Rust)

Dev, Claude Code and Codex reach one implementation of each, in `rust/`: Dev links it as a library (a call, no MCP
hop), Claude Code and Codex call the same code over MCP.

**Search** is `rust/trigram` (crate `hanzo-trigram`, re-exported as `hanzo_mcp::trigram`), the engine behind
`fs search_text` and `code search_symbol`. It is `tgrep-core` (the hanzoai fork of Microsoft's tgrep, MIT,
`~/work/hanzoai/tgrep`) linked in process and pinned by exact commit, with its `docs` feature. No `rg` is spawned.
`.gitignore`, hidden files and binary extensions are skipped as `rg` skips them; a file past 16 MiB is not read.

- Hits are ranked by file (matching lines; for a symbol, definitions x 2^32 + references, so a defining file precedes
  every using file), then path, then (inside a file) definitions before uses, then line. A page is an offset into that one list, so `cursor` really pages. (Before,
  `rg` stopped at `limit` and a cursor repeated page one.)
- A symbol is an identifier on word boundaries; a hit is `definition` when the line reads like a declaration of it
  (`fn x`, `def x`, `class x`, `const x`, `func (r) x`, `x = function`, `#define x`), else `reference`. This is textual:
  it can call a comment a reference. `code search_symbol` reads code files unless `pattern` names others.
- A glob that names a document type (`*.pdf`, `*.docx`, `*.xlsx`, `*.zip`, `*.tar.gz`) makes `search_text` read
  documents under the tree; a document named as `uri` is always read. A hit inside one adds `entry` (archive members,
  joined by `!`) and `place` (`page 2`, `slide 3`, `para 5`, `sheet Data!B4`), and its `line` counts from the start of
  that part. Plain hits carry neither key.
- A `limit` bounds the work, not just the list: every file is weighed first (matching lines counted, no hit held),
  then hits are read from the heaviest files until the limit is met, and the answer is the head of the unlimited list.
  A pattern that matches 1.28 million lines of a 112 MB tree answers `limit=50` in 0.14 s; unlimited it takes 15 s
  and holds them all, which is why the tools always pass a limit.
- **The index** (`hanzo-mcp index [DIR]`, or `tgrep index`, or `hanzo_trigram::index::build`) writes tgrep's trigram
  index to `DIR/.tgrep` (about two thirds the size of the source; add it to your ignore file). With one at or above the
  searched directory, a search asks it which files can match and reads only those. The answer is the scan's: candidates
  are matched against their current bytes, and every file whose content or name changed at or after the build is read
  from disk whether the index lists it or not, found by a walk of names and metadata (no watcher, so no staleness and no
  free lunch: that walk is what the index costs). `Index::Only` refuses to scan, which is how the tests prove the index
  answered; they hold index, scan and default equal over 18 queries, before and after edits, creates, deletes and
  renames. Measured (112 MB, 9,026 files, cores 0-4, medians): `rg` 43-55 ms including its spawn, scan 75-93 ms, indexed
  28-50 ms. On a small tree (60 to 80 files) the library call is 2.5-5.4 ms against `rg`'s 5.3-6.1, the difference being
  the spawn. A tgrep server with a watcher would drop the walk; attaching to one is not built.
- Names, schemas and answer shapes of `fs` and `code` are unchanged.
- Dev: `hanzo_trigram::search(&Query::symbol(root, "Parser"))`. A dependency on it brings `libsqlite3-sys` (tgrep's
  managed-index code), so a crate that links another SQLite patches `rusqlite` as `hanzoai/dev` does
  (`[patch."https://github.com/rusqlite/rusqlite.git"] rusqlite = "=0.39.0"`). In this crate it forces `cc` past what
  the tree-sitter grammars allow, so Cargo holds `tree-sitter-{c,cpp,javascript,python,rust,typescript}` at their
  previous patch releases. Gating `managed/` behind a feature in the fork removes both.

**`exec` and the classifier.** `exec` asks a `Classify` (`rust/src/tools/verdict.rs`: command and cwd in, a `Verdict` of
`allow | ask | deny` with reasons out) before it runs a command, and the classifier is installed: `hanzo-shell`
(`rust/shell`, pure Rust, no C, no tree-sitter), behind `tools::Shell`, which `ToolRegistry::with_defaults` installs.
- **Policy** (`refusal(verdict, approved)` is the one place): a `deny` is refused and `approve: true` never lifts it; an `ask`
  is refused ("approval required: <reasons>; … run the call again with `approve: true`") until the call carries `approve: true`,
  which the client's own permission prompt then shows beside the command; an `allow` runs. Every answer carries `verdict`
  (`approved: true` on an approved ask). `approve` is a flag the model sets, not a credential: it moves the decision to the
  client's prompt and nowhere else.
- **The shell and the environment are part of the command.** `exec` runs only through `sh bash dash zsh ksh ash` (any other
  `shell` is a `deny`, since the classifier reads shell), and `env` is read beside the text (`Classify::classify_env`:
  `BASH_ENV`, `ZDOTDIR`, `LD_PRELOAD`, `NODE_OPTIONS=--require …`, a `PATH` with scratch space in it are an `ask`).
  `git` (`GitTool::classified`) asks the same classifier about every git it runs, refuses a `deny` and an `ask` that makes git
  run a program, and always runs with `core.fsmonitor=false`; `ui install` no longer passes the component name to `sh -c`.
  Other spawners (`agent`, `lsp` installs, `browser`, `fetch`) do not route through the seam.
- **What it reads.** A bash grammar (brush-parser 0.4.0, MIT, PEG) gives the AST: pipelines, `&& || ;`, subshells, `$(…)` and
  backquotes, loops, `if`/`case`, functions, here-strings, here-documents (a body with no end runs to the end of input), arithmetic,
  process substitution, brace expansion, `$'…'`, `${IFS}`, parameter defaults and patterns that hold commands. Variables are followed
  (a name set on one path only is, on the other, empty: `rm -rf $d/`), `cd` moves the directory, `$!` is a job this script started.
  Bodies run by an interpreter are read in turn: `bash -c`, `sh` fed by a here-document, a here-string or a pipe whose text is
  known (`echo '…' | sh`), `eval`, `trap`, `xargs`, `find -exec`, `ssh host '…'` (as a remote, with no workspace), a script the
  command wrote and runs (`cat > s.sh <<EOF … EOF; bash s.sh`), and a script on disk (`Files`). Python (`python -c`, `-`,
  heredoc, a `.py`) is parsed by rustpython-parser 0.4.0 (MIT, pure Rust, pinned; it fails closed on PEP 701 f-strings and 3.14
  syntax): `subprocess`/`os.system` with a known command are classified as shell, `open(…, 'w')`, `shutil.rmtree`, `Path.write_text/unlink`,
  sockets and `eval`/`exec` by their path or reach. `node -e`, `perl -e`, `ruby -e`, `php -r`, `lua -e` get a token scan
  (`inline.rs`): fine only when none of the words that reach out of the process appears.
- **The tiers.** `allow`: reads, and builds and tests in the workspace (the directory the command runs in, plus `--project-dir`
  and `HANZO_MCP_ROOTS`; `/tmp` and friends are scratch). `ask`: writes outside the workspace, network writes (`curl -d`, `git push`,
  `kubectl apply`), publishing (`npm/cargo publish`, `docker push`), code it cannot read (`curl … | sh`, `node -e` that uses
  `child_process`), unknown commands. `deny`: `rm -r` outside the workspace or of `/`, `~`, `.`, `*`; `dd`/`mkfs` on devices; `git reset --hard`,
  `git clean -f`, `git checkout .`; `terraform apply/destroy`; `kubectl/helm delete`; `aws … rm/delete/terminate`; `gh pr merge`; `sudo`
  and kin (also behind `env`, `timeout`, `nice`, `nohup`, `flock`, `chroot`, `xargs`, `watch`); reads of `.env*`, ssh/gpg keys, `~/.aws`,
  `~/.kube`, KMS secret values; sending any of them anywhere; a force push to a protected ref. `find -delete` and `find -exec rm` ask
  inside the workspace and deny outside it.
- **Measured** on 408,231 Bash commands of the owner's transcripts (`~/scratch/decision/done/traces`, 3,959 sessions; each run with
  its own recorded cwd), against kai-gateway `src/safety.ts` on the same commands: safety.ts flags 20.69% (15.27% `unparsed`); the
  classifier answers allow 74.1% / ask 22.9% / deny 3.0% with the workspace the cwd alone, 88.2% / 9.6% / 2.2% with `~/work`,
  `~/.cache` and `~/scratch` as roots, and cannot read 0.22% (0.018% are shell that does not parse; the rest are Python it cannot read
  and runtime-built commands). Parse and classify: p50 63 µs, p99 0.6 ms, p99.9 1.6 ms, max 25 ms; the cache (`Classifier`, keyed by
  the whole command and context, never by a hash) answers a repeat without parsing, and a command that read a script from disk is not cached.
- **wasm.** `cargo build -p hanzo-shell --target wasm32-unknown-unknown --release --features wasm`, then
  `wasm-bindgen --target nodejs|web --out-dir pkg target/wasm32-unknown-unknown/release/hanzo_shell.wasm` (3.9 MB); `classify(command,
  '{"cwd","home","roots","temp","remote"}')` returns `{"risk","findings":[{"risk","kind","reason"}]}`; `rust/shell/tests/wasm.mjs` is the smoke
  test. kai-gateway can replace `safety.ts` with it; its categories map from `kind` (`Kind::category`).
- **Does not read:** symlinks (paths are read as text; the workspace root is canonicalized), what an installed program does beyond its
  name and arguments, JavaScript/other-language *files* (judged by where they are), values that only the running shell knows,
  `zsh`-only syntax beyond glob qualifiers and parameter flags (asked about). `HANZO_MCP_FORCE_SHELL` is the server's own choice.

**The surface a client is charged for.** Every schema in `tools/list` is paid for each turn. `--tools fs,code,exec` lists and serves only those.
A name the server does not carry fails at startup; a call outside the list answers `Unknown tool`. The list is in one
order on every start (built-ins in fixed order, registered tools by name; it was `HashMap` order, different in every
process, which no prompt cache survives). `rust/tests/test_tool_surface.rs` holds the order and keeps fs, code, exec and
hanzo under 16 KB.

**Turning it on.**

    cargo build --release --locked --manifest-path rust/Cargo.toml --bin hanzo-mcp   # or the release artifact
    claude mcp add hanzo -- hanzo __mcp -- hanzo-mcp --tools fs,code,exec,hanzo
    codex mcp add hanzo -- hanzo __mcp -- hanzo-mcp --tools fs,code,exec,hanzo

`hanzo __mcp -- <server> [args]` is the launcher that answers the handshake at once; `hanzo-mcp --tools ...` alone works
the same without it. Dev links crates instead: `hanzo-trigram` for search, `hanzo-actions` for Kai Actions, `hanzo-mcp` for `ExecTool`.

## Kai Actions

The executor is the crate `hanzo-actions` (`rust/actions`), run as `hanzo-mcp kai run|plan|list|triggers`. It matches
a request to saved actions, asks Kai (`/v1/decisions`) only to choose between several, and never writes a command.
An effect that is `outside`, `remote` or `destroy` needs approval.

## `llm` — models, limits, who paid

`llm` (`src/tools/llm.ts`, Rust `rust/src/tools/llm_tool.rs`) is the AI plane
by action over `api.hanzo.ai`, with the same bearer as `hanzo`. Both runtimes
answer the four actions below the same way; Rust also keeps `consensus` and
`list`, which TypeScript serves from `think`:

| action | route | answers |
|---|---|---|
| `query` | POST `/v1/chat/completions` | the completion; `model` (X-Routed-Model, else the body's), `served` (X-Hanzo-Served), `paid_by` (X-Hanzo-Paid-By), `usage_state`, `usage_class`, `fallback`, `fallback_reason`; a header not sent is null |
| `models` | GET `/v1/models` | id, family, class, outputs, context_window, supports, per-million prices, `variable`; `search`, `class`, `family`, `capability` narrow |
| `limits` | GET `/v1/ai/limits` | plan, state, period, per-class percent/state/paying/resets_at, session and day windows, limited, paused, actions, upgrade, credits_after_allowance |
| `feedback` | POST `/v1/ai/feedback` | what Enso recorded |

`model` picks; default `enso-auto`, `auto` is Enso's pick. `fallback: true` sends
`X-Hanzo-Fallback: allow`, so a refused model's fallback answers instead and the
result names it. `capability` is `tools`, `vision`, `reasoning` (the catalog's
`supports_*`) or a modality the model takes or makes (`image`, `embeddings`,
`decision`, ...). `variable` marks a router SKU billed at the answering model's
cost, whose listed price is not what a call costs.

**No figures.** `limits` copies named fields only (percent, state, paying,
resets_at, actions), so an amount, count or cap in an answer never reaches a
result. `PUT /v1/ai/limits` is not offered here.

**Refusals** (`src/tools/refusal.ts`, Rust `hanzo_api::refusal`): a 402 or 429
whose code is `plan_allowance_used`, `paid_plan_required`, `free_plan_cap`,
`model_cap`, `usage_cap_exceeded` or `insufficient_balance` is the error result
`{"error": {status, code, message, class?, model?, fallback?, window?,
resets_at?, actions}}`. Clients switch on the code (hanzoai/ai
`object.LimitHit`). The message is the server's own sentence, which names no
figure. Actions keep kind, label, url, plan and model. `limit`, the name of the
spent window, is passed on as `window`. The gate's `{error: {...}}` and a
controller's `{status: "error", msg, code}` read the same. A 401 is
`signed out — sign in` (code `SIGNED_OUT`), never the status or the server's body. Any other non-2xx
stays `<status>: <sentence>` (in Rust, the `UPSTREAM` envelope).

## `lsp` — one tool, two planes

`lsp` (Rust `rust/src/tools/lsp_tool.rs`, Python
`python-sdk/pkg/hanzo-tools-lsp`) answers the same questions from either a
language server on the local tree or the indexed corpus behind
`/v1/code/lsp`. `file` names the file; **`repo` (a git.hanzo.ai slug, with
optional `rev`) is what picks the plane** — cloud when present, local
otherwise. It is one tool, not two: a local server cannot see a dependency it
has no source for, and the cloud index cannot edit your working tree.

Actions map onto `/v1/code/lsp` ops. `locate` is one op carrying a `relation`,
because "where is X" is one question with four answers, not four routes:

| action | op | relation |
|---|---|---|
| `definition` | `/v1/code/lsp/locate` | `definition` |
| `references` | `/v1/code/lsp/locate` | `reference` |
| `type` | `/v1/code/lsp/locate` | `type` |
| `implementation` | `/v1/code/lsp/locate` | `implementation` |
| `hover` | `/v1/code/lsp/hover` | — |
| `symbols` | `/v1/code/lsp/symbols` | — |
| `diagnostics` | `/v1/code/lsp/diagnostics` | — |
| `completion` | `/v1/code/lsp/complete` | — |

Body: `{repo, rev?, path, line, character, relation?}`. The wire is LSP's own
frame — **0-based line, 0-based UTF-16 character** — while the tool's `line`
stays 1-based for callers, so both planes shift it at the same boundary.
`rename`, `code_action`, `organize_imports` and `status` need a working tree
and say so rather than calling out; `type`, `implementation` and `symbols` are
the index's to answer and say so rather than spawning a server.

LSP lives UNDER `/v1/code` beside `search`, `context`, `ask`, `index` — one
home for code intelligence.

## `iam` — how identity is addressed

IAM's CRUD lives under `/v1/iam/` and nowhere else. A row is a path, not a query:
`/v1/iam/{plural}/{owner}/{name}` for users, organizations, roles, applications,
providers, permissions, invitations and tokens; sessions carry the application
too (`/v1/iam/sessions/{owner}/{name}/{application}`). Audit rows are
`/v1/iam/audit-logs`.

A list GET answers one object keyed by the plural (`{"users":[…],"total":N}`); an
item GET answers the bare record, except providers, which wrap
(`{"provider":{…}}`). A refusal is RFC 9457 problem+json and absence is 404 —
so a non-2xx answer is an error to raise, never a payload to read. The
`{status,msg,data}` envelope survives on `/v1/iam/account`, `/v1/iam/memberships`,
`/v1/iam/keys/{principal,org}` and `POST /v1/iam/delete-membership`. Write bodies
are the flat row, except users: `{"user":{…},"password":"…"}`.

`owner` is scope, not a constant. Send it only when the caller names one and let
the server resolve the rest from the credential — a hardcoded org answers 403 to
everyone outside it, and IAM's capability allowlists decide the rest.
`/v1/iam/applications` is the one list that requires `owner`; ask for it.

## Calls to the cloud are tried again, and heavy tools are optional peers

`src/tools/retry.ts` is the one retrying fetch for the cloud door (`cloud.ts`): a 429 waits the
`Retry-After` (seconds or an HTTP date, at most a minute) or backs off with jitter; a 500, 502, 503, 504, a
timeout, a reset or a refused connection is tried again; four tries; any other answer is the answer. A
failure is tried again only for a read (`get_*`) or a write that carries a `requestId` (the cloud answers
it once); `post_agent_coding` is given one per call, the same on every try. `@lancedb/lancedb` and
`@xenova/transformers` are optional peers, never installed with the package and loaded on
first use; the tool that needs one answers with the install command. An empty-cache `npx -y` start
answered `initialize` in 52.7s with them as optional dependencies (241 packages) and 8.5s without (101).

## `browser` and `cdp` — the user's browser over ZAP

The browser is reached the way Python `hanzo-mcp` reaches it: through this
login's ZAP router (zapd, HIP-0069). An fcntl lock on
`$XDG_RUNTIME_DIR/zap/zapd.lock` elects one process as router; it owns
`zapd.sock` and the loopback door (9998, else 21000-21007) that admits the
Hanzo extension's Blink origin without pairing. The extension registers as
`browser/<host>/<engine>-<id>`; a command is one ROUTE (method + string
params, the extension's `decodeCmd` body) answered by one RESPONSE (JSON, or
`ERR:<why>`).

- **Rust** (`rust/src/zap.rs`) links `zapd` 1.1.9 from crates.io, which runs on
  Windows too: there the door for local nodes is a named pipe and the election
  `LockFileEx` (zapd's `src/os/windows.rs`). `main` calls `zap::seat()`:
  it stands for router and joins as `mcp/hanzo-<pid>`, as Python does.
  `hanzo-mcp pair [--reset]` prints the door's code for a browser that must
  pair.
- **Native host** (`rust/src/native.rs`): the same binary run as
  `hanzo-zap-host` is Chrome/Firefox native messaging host `ai.hanzo.zap`,
  relaying `{"z": base64 envelope}` messages to the socket, as Python's
  `native_host.py` does. Each start registers it (a symlink at
  `~/.hanzo/zap/hanzo-zap-host`) with every installed browser, but never over
  a manifest whose program exists: Python's host serves the same extension,
  and two runtimes rewriting one file would trade it forever. On Windows the
  host is a hard link `hanzo-zap-host.exe`, each browser finds its manifest
  through its `HKCU\Software\…\NativeMessagingHosts\ai.hanzo.zap` key (set
  with `reg.exe`), and the relay opens the router's pipe and refuses it unless
  its server is `zapd::holder()`. That Windows path is compiled in CI, not run:
  zapd's own election runs on a Windows runner in its CI.
- **TypeScript** (`src/zap.ts`) is a consumer only: zapd has no JS or wasm
  build, so it joins whichever process holds the lock and never stands for
  router. With no router it says so (`NO_ROUTER`). Node cannot read a unix
  socket's peer credentials, so unlike zapd's own node it does not check the
  peer is the lock holder; it trusts the 0700 runtime dir, which it refuses
  otherwise.
- `browser` (`rust/src/tools/browser_tool.rs`, `src/tools/browser.ts`) carries
  Python's `ACTIONS` table verbatim: names, topics, usage, extension method,
  `hanzo.act` op. Core parameters are typed; the rest ride in `args`, and an
  unknown `args` key is refused. An action with a method goes to the browser;
  with none registered it falls back to headless Playwright, except a ref
  (`@e2`), `annotate`, or an explicit `BROWSER_BACKEND`, which error instead.
  Rust's fallback is the full driver; TypeScript's covers core, navigation and
  tabs. A capture is saved under `~/.hanzo/screenshots` and returned as an MCP
  image block.
- `cdp` sends a raw CDP method verbatim to the same browser; no fallback.
- Tests never touch the owner's router: `rust/tests/test_browser_tools.rs`
  embeds the router on a private `XDG_RUNTIME_DIR`/`XDG_STATE_HOME`/`HOME` with
  a pairing pinned to a random port; `test/tools/browser.test.ts` runs PyPI
  `zapd` as the router in another process. Both use a fake extension.

## Parity with hanzo-mcp (Python)

Python `hanzo-mcp` (`python-sdk/pkg/hanzo-tools-*`) is the reference. Counted
from code, one row per registered Python tool: **72 tools**. TypeScript: 17 yes,
23 partial, 32 missing. Rust: 28 yes, 19 partial, 25 missing. † not a
`hanzo-mcp` dependency (extras); ‡ shipped but disabled when `hanzo` is on.

| Python tool (pkg) | TS | Rust |
|---|---|---|
| agent (agent) | partial `src/tools/think.ts` (action=agent only) | yes `rust/src/tools/agent_tool.rs` |
| zen (agent) | missing | yes `agent_tool.rs` (agent action=zen) |
| review (agent) | missing | yes `agent_tool.rs` |
| hanzo (api) | yes `src/tools/unified/hanzo.ts` | yes `rust/src/tools/hanzo_tool.rs` |
| api (api) ‡ | missing | missing |
| auth (auth) ‡ | missing | partial `hanzo_tool.rs` (no login) |
| billing, commerce, iam, ingress, kms, team, s3 (†) | partial `hanzo.ts` (`call svc=…`) | partial `hanzo_tool.rs` (`call svc=…`) |
| paas (paas) † | partial `hanzo.ts` (`call svc=platform`) | partial `hanzo_tool.rs` (`call svc=platform`) |
| mpc (mpc) ‡ | missing | missing |
| browser (browser) | partial `src/tools/browser.ts` (all 88 names; Playwright fallback core/navigation/tabs) | yes `rust/src/tools/browser_tool.rs` (no Firefox BiDi fast path) |
| cdp (browser) | yes `src/tools/browser.ts` | yes `rust/src/tools/cdp_tool.rs` |
| playwright (browser) | partial (`browser` with `BROWSER_BACKEND=playwright`) | partial (same) |
| code (code) | partial `src/tools/unified/code.ts` (search/context/ask/index are `code_*`) | partial `rust/src/tools/code_tool.rs` |
| computer (computer) | relay to the native tool (`src/tools/computer.ts`) | partial `rust/src/tools/computer_tool/` (no touch, record, locate, pixel, regions) |
| config (config) | missing | yes `rust/src/tools/config_tool.rs` |
| mode (config) | partial `src/tools/mode-preset.ts` (no activate, show) | yes `rust/src/tools/mode_tool.rs` |
| workspace (config) | yes `src/tools/unified/workspace.ts` | yes `rust/src/tools/workspace_tool.rs` |
| sql_query, sql_search, sql_stats, graph_add/remove/query/search/stats (database) † | missing | missing |
| devserver (devserver) | missing | missing |
| neovim_edit, neovim_command, neovim_session (editor) † | missing | missing |
| fs (fs) | yes `src/tools/unified/fs.ts` | yes `rust/src/tools/fs_tool.rs` (search_text on `rust/trigram`: ranked, paged, documents) |
| gimp (gimp) † | yes `src/tools/gimp.ts` | missing |
| ide (ide) † | missing | missing |
| jupyter (jupyter) † | missing | missing |
| llm (llm) | partial `src/tools/llm.ts` (query, models, limits, feedback; consensus is `think`'s) | partial `rust/src/tools/llm_tool.rs` (no enable, disable, test) |
| consensus (llm) | yes `think.ts` (action=consensus) | yes `llm_tool.rs` (action=consensus) |
| lsp (lsp) | missing | yes `rust/src/tools/lsp_tool.rs` |
| mcp, mcp_add, mcp_remove, mcp_stats, proxy (mcp) † | missing | missing |
| memory (memory) | partial `src/tools/memory.ts` (no create, kb) | yes `rust/src/tools/memory_tool.rs` |
| fetch (net) | partial `src/tools/unified/fetch.ts` (no web_read, research) | partial `rust/src/tools/fetch_tool.rs` (web_read is a tool) |
| vision (net) | missing | partial `rust/src/tools/vision_tool.rs` (ask only) |
| plan (plan) † | partial `src/tools/plan.ts` (no get, clear, intent, route, compose, chains) | partial `rust/src/tools/plan_tool.rs` (no intent, route, compose, chains) |
| think (reasoning) | partial `think.ts` (no review) | yes `rust/src/tools/think_tool.rs` |
| critic (reasoning) | yes `think.ts` (action=critic) | yes `think_tool.rs` (action=critic) |
| refactor (refactor) | partial `src/tools/refactor.ts` (no rename_batch) | partial `rust/src/tools/refactor_tool.rs` (no rename_batch, find_references) |
| repl (repl) † | missing | missing |
| zsh, exec, ps (shell) | yes `src/tools/unified/exec.ts` | yes `rust/src/tools/exec_tool.rs` |
| open, curl, wget (shell) | yes `fetch.ts` (open, request, download) | yes `fetch_tool.rs` (same) |
| npx, uvx, jq (shell) | yes `src/tools/packages.ts` | yes `rust/src/tools/runner.rs`, `rust/src/tools/jq_tool.rs` |
| test (test) † | missing | missing |
| tasks (todo) | `plan` | `plan` |
| ui (ui) | partial `src/tools/unified-ui.ts` (no ask, semantic_search, index) | partial `rust/src/tools/ui_tool.rs` (7 of 18 actions) |
| git (vcs) | yes `src/tools/git.ts` | yes `rust/src/tools/git_tool.rs` |
| vector (vector) † | partial `src/tools/vector-search.ts` (legacy; no embed) | missing |
| version, stats (system) | missing | yes `rust/src/tools/system_tool.rs` |
| tool (system) | missing | partial `system_tool.rs` (no install, upgrade, reload, self_update) |
| kai (Kai Actions), not in Python | missing | CLI `hanzo-mcp kai`, executor `rust/actions` |

A grouped row counts once per Python tool it names. `npx` and `uvx` are
`exec` of the argv they build, with no shell and a two-minute auto-background,
so a package server lands in `exec ps` / `exec logs`; in Rust a backgrounded
exec drains output to a log and records its exit. Rust `shell logs` counts
all lines while retaining at most the last 4 MiB of log bytes. It reports
`truncated` when that window omits part of the requested tail. Not in Python: TS
`code_*`; Rust `code_*`, `web_search`, `web_read`, `system`. Rust's `search` alias of fs is gone: `fs action=search_text`
is the one search. Recount after closing a gap and update both numbers.

## Canonical role
Part of the AI/agents SDK line. This TS package (`@hanzo/mcp`) is canonical; the
Python `hanzo-mcp` (PyPI) and Rust `hanzo-mcp::brain` mirror the same tool surface
1-to-1 — tool names and action schemas identical across runtimes. Where they do not yet, the
parity table above says so. DRY: one impl
per tool in its canonical home; do not duplicate tool logic across runtimes beyond
the shared schema. Full model: `~/work/hanzo/SDK-ARCHITECTURE.md`.

## Install / run
```bash
npm i -g hanzo                 # any OS incl. Windows; Unix also: curl -fsSL https://hanzo.sh | sh
hanzo mcp                      # native Rust hanzo-mcp over stdio; -t sse for HTTP
claude mcp add --scope user hanzo -- npx -y hanzo mcp   # register, no prior install
codex mcp add hanzo -- npx -y hanzo mcp
```
`npm i -g hanzo` installs a launcher only; the native binary downloads on first
use, SHA-256 checked. The native server has NO `serve` subcommand (`hanzo mcp
serve` is tolerated). Client JSON: `{"command":"npx","args":["-y","hanzo","mcp"]}`.
The TypeScript package is the secondary path, for its TS-only tools:
`npx -y @hanzo/mcp serve` (or `pip install hanzo-mcp` for Python).

## Publishing
This repo is the only place `@hanzo/mcp` publishes from. `hanzoai/extension`
vendors a copy under `packages/mcp` as a build input; it is marked `private` so
a workspace-wide publish there can never ship a fork over this line. Leave it
private.

Hanzo Factory runs `.hanzo/workflows/publish.yml` on main. It checks the registry, typechecks and bundles the package, then publishes with the org-root KMS secret `prod/NPM_TOKEN`. The root `hanzo.yml` runs CI.

Verify a release with `npm view @hanzo/mcp version`, never with a green run.

## Key entry points
- `src/tools/unified/` — HIP-0300 action-routed tools (fs, shell, repl, code, fetch, workspace, hanzo)
- `src/tools/` — individual/legacy tools (git, think, memory, plan, mode)
- `rust/src/tools/` — Rust native tools (exec, git, fetch, code, computer)
- `scripts/smoke-mcp.ts` — protocol smoke test run in CI

## Brand rules (hard — enforce in all docs/code)
- Hanzo is a full **AI SDK / AI cloud**, never an "LLM gateway" or proxy; never
  position against LiteLLM.
- Zen models are our own family (Zen 3+ / Qwen 3+ series only, never legacy Qwen 2) — never name upstream models.
- Paths are `/v1/` only — never an `/api/` prefix.
- Voice: "Hanzo — the Open AI Cloud." Modern, crisp, developer-first. Hanzo AI is Techstars '17.

## Cross-Runtime Parity (TypeScript, Rust, Python)
- Rust and TypeScript share the 16 canonical names listed above. Pure Python has a separate registry.
- Unified auth across Rust (`rust/src/hanzo_api.rs`), TypeScript (`src/tools/hanzo-auth.ts`), and Python (`hanzo_mcp/tools/canonical.py`):
  `HANZO_API_KEY` -> `HANZO_USER_KEY` -> `API_KEY` / `HANZO_TOKEN` -> active CLI login (`hanzo auth token`, never `/usr/bin/hanzo`; asked on every request, never held), respecting `HANZO_API_BASE` / `HANZO_API_URL` / `HANZO_CLOUD_API` (default `https://api.hanzo.ai`), `HANZO_ORG` (`X-Org-Id`), and `LOCAL_KAI_URL`.
- Binaries:
  - Rust (primary native binary): `hanzo-mcp` v1.1.45 (`~/.local/bin/hanzo-mcp`, `~/.local/bin/mcp -> hanzo-mcp`)
  - TypeScript: `@hanzo/mcp` v2.4.29 (`dist/cli.js`)
  - Python: `hanzo-mcp` (`python-sdk/pkg/hanzo-mcp` — delegates `serve` to native Rust `hanzo-mcp` unless `HANZO_MCP_PURE_PYTHON=1`, and provides all 19 canonical tools in pure-Python mode)


## fs apply_patch: base_hash is optional (2026-11-16, hanzo-inc/cloud#758)
- Rust `fs` (`rust/src/tools/fs_tool.rs`, crate 1.1.x): `apply_patch` takes `uri`, `old_text`
  (must match exactly once), `new_text`; `base_hash` is optional and still refuses a stale edit
  when sent. Requiring a read first made models loop (refused call, read, retry) and burned
  hundreds of thousands of cached tokens per edit. The schema now says which fields are required.
- TS `src/tools/unified/fs.ts` (@hanzo/mcp 2.4.23) matches: base_hash optional, the same schema
  words, and an apply_patch sent a `*** Begin Patch` text in `input` is told to use action `patch`.
  Test: `test/tools/unified/fs.test.ts`. python-sdk `hanzo_tools.fs.FsTool` follows in hanzoai/python-sdk.
- The Rust fix first ships in hanzo-mcp 1.1.37 (tag `rust-v1.1.37`); 1.1.36 predates it.
