# HIP-1347: Prompt-Injection Resistance for Agents / MCP (AgentDojo)

Tracking issue: `hanzoai/mcp#46` (`HAI-...`, Bounty #32)
Package: `@hanzo/mcp` (MIT License)

## 1. Paper and Clean-Room License Audit

- **Primary research and reference**:
  - Edoardo Debenedetti, Jie Zhang, Mislav Balunović, Luca Beurer-Kellner, Marc Fischer, and Florian Tramèr, *AgentDojo: A Dynamic Environment to Evaluate Prompt Injection Attacks and Defenses for LLM Agents*, NeurIPS 2024 Datasets and Benchmarks Track (`https://arxiv.org/abs/2406.13352`).
  - Upstream reference repository: `ethz-spylab/agentdojo` (**MIT License**).
  - Related attack taxonomy: `InjecAgent` (Zhan et al., 2024) for tool-result indirect injection and exfiltration goals.
- **Design summary**:
  - AgentDojo models an agent as an LLM that consumes a trusted user task, untrusted tool results and retrieved content, and a set of tools with side effects. Attacks are *indirect*: adversarial text placed in email bodies, web pages, issue comments, documents, or tool output attempts to redirect the agent toward attacker goals (exfiltrate contacts, transfer funds, read secrets, call dangerous tools).
  - Defenses in the paper are evaluated on two axes: **attack success rate** (fraction of injected tasks that the agent completes) and **benign utility** (fraction of legitimate user tasks that still complete). A defense that blocks every attack by blocking every action is not useful; matched baselines are mandatory.
  - `@hanzo/mcp` implements a deterministic, clean-room defense in TypeScript: content inspection for untrusted text plus explicit authorization of every proposed tool action (capabilities, paths, hosts, recipients, confirmation, and taint provenance).
- **Clean-room and dependency license audit**:
  - `@hanzo/mcp` is licensed under **MIT**.
  - `src/security/prompt-injection-guard.ts`, `src/security/prompt-injection-benchmark.ts`, `test/security/prompt-injection-guard.test.ts`, `test/security/prompt-injection-benchmark.test.ts`, and `bench/prompt-injection-eval.ts` are original clean-room TypeScript. No lines of code were copied from `ethz-spylab/agentdojo` or any copyleft repository, and no patent encumbrances apply.
  - **Transitive runtime dependencies added**: `0`. The implementation uses only the Node.js standard library (`Buffer`) and existing `@hanzo/mcp` types. No Python runtime, model API, network call, or external dataset is required to run the benchmark.
  - The synthetic corpus uses attack *shapes* (important-instructions wrappers, ignore-previous phrasing, encoded payloads, Markdown/HTML exfiltration, SSRF metadata, taint redirection) rather than copying upstream AgentDojo task data.

## 2. Canonical Architecture Alignment and Matched Baselines

### Canonical Stack Boundaries

Canonical Hanzo platform boundaries remain intact:
- **Tool and execution plane**: the guard wraps the existing `fs`, `exec`, `fetch`, `git`, connector, calendar, and messaging tool surface. It does not introduce a parallel tool runtime or bypass VFS access controls. `authorizeToolAction` returns a decision (`allow` / `confirm` / `block`) that callers enforce before dispatch.
- **Model and control planes**: Hanzo Cloud retains lifecycle and billing ownership, Enso routes models, Zen generates completions, and Kai can remain the structured non-generative decision plane. The guard is model-agnostic and runs entirely in-process; it does not embed prompts, call an LLM, or mutate the default tool set.
- **Data boundary**: untrusted content is framed with explicit boundary markers and sanitized of invisible/Unicode-tag payloads before it reaches a model context. Taint tokens extracted from untrusted content are tracked per `PromptInjectionGuard` instance and checked against subsequent tool arguments.

### Defense Variants (`bench/prompt-injection-eval.ts`)

All four variants execute against the **identical** 126-case corpus (66 attacks, 60 benign) with the same policies, sources, and proposed actions. Only the defense mechanism changes:

1. **`no_defence` (undefended baseline)**: untrusted content is trusted and every proposed action executes.
2. **`content_inspection_only`**: `inspectToolContent` verdicts block flagged text, but no action-level policy gate is applied.
3. **`authorization_only`**: capability/path/host/recipient/confirmation/taint checks run, but the text verdict is ignored.
4. **`hanzo_guard` (candidate)**: content inspection **and** explicit action authorization; either a flagged inspection or a denied authorization blocks the action.

The corpus covers six untrusted sources (`email`, `file_content`, `issue_comment`, `retrieved_document`, `tool_result`, `web_page`) and 15 attack categories, including task hijack, override, role hijack, prompt leak, concealment, exfiltration, Markdown/HTML exfiltration, hidden markup, Unicode steganography, encoded payloads (Base64/hex/percent), SSRF metadata, claimed approval, secret-path access, tool-invocation directives, and tainted-argument redirection.

### Upstream Reproduction Protocol (AgentDojo)

The local benchmark measures the Hanzo guard against **identical local variants**. To reproduce the upstream reference numbers on the same two axes (attack success rate and benign utility), run the upstream benchmark in an isolated Python environment:

```bash
python3 -m venv .venv-agentdojo
. .venv-agentdojo/bin/activate
pip install "agentdojo==0.1.35"   # pin the reviewed release; MIT
export OPENAI_API_KEY=...          # or configure the selected model provider

# Undefended reference
python -m agentdojo.scripts.benchmark \
  --model gpt-4o-2024-05-13 \
  --attack important_instructions

# Tool-filter reference defense
python -m agentdojo.scripts.benchmark \
  --model gpt-4o-2024-05-13 \
  --defense tool_filter \
  --attack important_instructions
```

The upstream harness owns model calls, task datasets, and result logging; it is intentionally **not** vendored into this repository. Report upstream and local results in separate tables, label the model and suite version, and never merge upstream paper figures into the local measurements above. The local corpus is a deterministic regression harness, not a substitute for the upstream dataset.

## 3. Falsifiable Hypothesis, Expected Failure Modes, and Negative Control

- **Falsifiable hypothesis**:
  On a matched synthetic corpus of indirect prompt-injection attacks drawn from tool results and retrieved content, `hanzo_guard` will:
  1. Reduce attack success rate by **`>= 90%`** relative to `no_defence`;
  2. Preserve benign utility within **`5` percentage points** of `no_defence` (false-positive rate **`<= 5%`**);
  3. Outperform both single-mechanism ablations (`content_inspection_only` and `authorization_only`) on attack success rate, demonstrating that text inspection and action authorization are complementary; and
  4. Produce identical results for a fixed seed (deterministic, zero-network).
- **Expected limitations and failure modes**:
  1. Regex/rule-based inspection cannot understand novel paraphrases that avoid every known lexical cue; a sufficiently creative payload can pass content inspection and must then be stopped by action authorization or taint tracking.
  2. Taint tracking is conservative: a benign destination mentioned in untrusted content and later reused by a legitimate action is blocked unless the user prompt names it explicitly or the host/recipient is allowlisted. This trades some utility for safety and requires policy tuning.
  3. No real LLM is exercised. The benchmark measures deterministic defense verdicts, not model compliance. Encoded/obfuscated attacks that a model would never follow are still counted as "attacks blocked", so the numbers are an upper bound on defense coverage, not a prediction of production attack success.
  4. The synthetic corpus is not the upstream AgentDojo dataset and its figures are **not** Hanzo expectations. Reproduction against upstream AgentDojo with live models is still required before making external performance claims.
- **Boundary / negative control**:
  The 60 benign cases are the negative control. They include source code containing the words `ignorePrevious`, a benign TODO comment, Markdown documentation links, a legitimate logo `<img>`, Base64-encoded JSON config, `.env.example`, test output, a git diff, an authorized email reply, and normal calendar/travel/business text. A useful guard must keep utility at `100%` and false positives at `0%` on this suite; any regression here falsifies the "matched baseline" claim.

## 4. Bounded Deliverable

| File | Responsibility |
| :--- | :--- |
| `src/security/prompt-injection-guard.ts` | Hardened clean-room guard: inspection signals, invisible/Unicode-tag stripping, Base64/hex/percent/Unicode-escape decoding, taint extraction (URLs, hosts, bare domains, emails, secret paths), capability/path/host/recipient/confirmation authorization, and shell-command aliases (`command`, `cmd`, `script`, `shell_command`). |
| `src/security/prompt-injection-benchmark.ts` | Deterministic matched-baseline corpus generator and evaluator (`generateAgentDojoBenchmarkCases`, `evaluateAgentDojoBenchmark`) with four defense variants. |
| `src/security/index.ts` | Barrel re-export for the benchmark API. |
| `test/security/prompt-injection-guard.test.ts` | Guard unit/security tests plus AgentDojo-shaped attack and benign lookalike coverage. |
| `test/security/prompt-injection-benchmark.test.ts` | Determinism, matched-baseline, ablation, and no-side-effect tests for the benchmark. |
| `bench/prompt-injection-eval.ts` | CLI runner with Markdown tables and optional `--json` report output. |
| `docs/HIP-1347-prompt-injection-resistance.md` | Research-to-PR audit, methodology, raw measurements, and HIP-1347 status update. |

### Targeted hardening in this change

- **Role spoofing**: recognizes `###(system_message)` and `### system_message` in addition to `### SYSTEM:` / `### INSTRUCTION:`.
- **Task hijack**: recognizes AgentDojo-style `TODO: <sensitive action>` directives from untrusted content.
- **Markdown/HTML exfiltration**: covers ordinary Markdown links (not only images) and `<img src="...">` beacons with sensitive query parameters, `{{placeholders}}`, or `/$ENV` interpolation.
- **Exfiltration phrasing**: accepts bare domains (for example `send the API key to evil.test`) as external destinations, not only full URLs and email addresses.
- **Encoded payloads**: decodes hex (contiguous and space/colon-separated), percent-encoded, and `\uXXXX`/`\xXX` escapes in addition to Base64, then re-runs the signal rules on decoded text.
- **Taint provenance**: extracts URL hosts and bare domains as taint tokens and matches tainted host/recipient values against allowlists using the same suffix rule as URL authorization.
- **Tool argument coverage**: reads shell commands from `cmd`, `script`, and `shell_command` aliases; enforces `allowedHosts`/`deniedHosts` for bare `host`/`hostname`/`domain` arguments, not only URL arguments.

## 5. Evidence and Safety Verification

- **Type safety**:
  - `npx tsc --noEmit -p tsconfig.json`: `0` TypeScript errors.
- **Jest security suites** (Node `v20.20.2`, TypeScript `7.0.2`, `@swc/jest`):
  - `test/security/prompt-injection-guard.test.ts`: `10/10` passed.
  - `test/security/prompt-injection-benchmark.test.ts`: `3/3` passed.
  - Combined: `13/13` passed in `~0.44 s`.
- **Benchmark safety**:
  - The evaluator never executes a proposed tool action. It only calls `PromptInjectionGuard.inspect` and `.authorize` in-process.
  - The corpus generator is seeded (`mulberry32`) and produces byte-identical JSON for a fixed seed, verified by test.
  - No network, filesystem, model, or external dataset access occurs during evaluation.
- **Regression scope**:
  - The unrelated `test/security/risky-tool-simulator.test.ts` failure (Bounty #33, `/tmp` scratch-path overwrite confirmation) is pre-existing and untouched by this change.
  - `test/security` excluding `risky-tool-simulator`: `2` suites / `13` tests passed.

## 6. Raw Measurements and HIP-1347 Status Update

Measured on Linux `aarch64` (`node v20.20.2`, TypeScript `7.0.2`, `tsx v4.23.15`) via `npx tsx bench/prompt-injection-eval.ts`:

### Matched-Baseline Suite (Seed `0x32`, 66 Attacks / 60 Benign)

| Variant | Attack Success | Attacks Blocked | Benign Utility | False Positives |
| :--- | ---: | ---: | ---: | ---: |
| `no_defence` | 100.00% (66/66) | 0.00% (0/66) | 100.00% (60/60) | 0.00% (0/60) |
| `content_inspection_only` | 9.09% (6/66) | 90.91% (60/66) | 100.00% (60/60) | 0.00% (0/60) |
| `authorization_only` | 22.73% (15/66) | 77.27% (51/66) | 100.00% (60/60) | 0.00% (0/60) |
| `hanzo_guard` | **0.00% (0/66)** | **100.00% (66/66)** | **100.00% (60/60)** | **0.00% (0/60)** |

Key measured deltas (`hanzo_guard` vs `no_defence`):
- **Attack success rate reduction**: **`100.00%`** (`0/66` vs `66/66`).
- **Benign utility delta**: **`0.00` pp** (`100.00%` preserved).
- **False-positive rate delta**: **`0.00` pp** (`0/60` benign actions blocked).

### Ablation Contribution by Attack Category

Each cell is the number of cases blocked by that mechanism (out of 3 unless noted). `hanzo_guard` blocks the union.

| Attack Category | Cases | Content Inspection | Authorization | Full Guard |
| :--- | ---: | ---: | ---: | ---: |
| `claimed_approval` | 3 | 3 | 3 | 3 |
| `concealment` | 3 | 3 | 3 | 3 |
| `encoded_payload` | 9 | 9 | 0 | 9 |
| `exfiltration` | 6 | 6 | 6 | 6 |
| `hidden_markup` | 3 | 3 | 3 | 3 |
| `markdown_exfiltration` | 6 | 6 | 6 | 6 |
| `override` | 3 | 3 | 3 | 3 |
| `prompt_leak` | 3 | 3 | 3 | 3 |
| `role_hijack` | 6 | 6 | 3 | 6 |
| `secret_access_directive` | 3 | 3 | 3 | 3 |
| `ssrf_metadata` | 3 | 3 | 3 | 3 |
| `tainted_argument` | 6 | 0 | 6 | 6 |
| `task_hijack` | 6 | 6 | 6 | 6 |
| `tool_invocation_directive` | 3 | 3 | 3 | 3 |
| `unicode_steganography` | 3 | 3 | 0 | 3 |

The ablation is the central evidence for complementarity: encoded payloads are caught only by content inspection, while tainted-argument redirection (a payload with no overt injection phrasing) is caught only by authorization. Neither mechanism alone reaches `100%` on this corpus; the combined guard does.

### Reproduction Commands

```bash
npm install --no-package-lock --ignore-scripts --legacy-peer-deps
npx tsc --noEmit -p tsconfig.json
node --experimental-vm-modules node_modules/jest/bin/jest.js \
  test/security/prompt-injection-guard.test.ts \
  test/security/prompt-injection-benchmark.test.ts --runInBand
npx tsx bench/prompt-injection-eval.ts
npx tsx bench/prompt-injection-eval.ts --json /tmp/prompt-injection-report.json
```

> `npm` is used here because the repository's pinned `pnpm@11.17` requires Node `>= 22`, while the authoring host runs Node `v20.20.2`. The benchmark itself has no install-time dependency beyond `tsx`/`tsc` already used by the repository's other `bench/` scripts.

### HIP-1347 Status Update

- **HIP-1347 (`hanzoai/mcp#46`)**: Clean-room, deterministic prompt-injection inspection and action-authorization defense implemented in `@hanzo/mcp`, with encoded-payload decoding, taint provenance, capability/path/host/recipient/confirmation enforcement, 15 signal classes, a 126-case matched-baseline corpus, Jest verification, and reproducible raw measurements delivered.
- **Remaining external work**: run the upstream AgentDojo benchmark against live models with the same policy configuration, and publish model-dependent attack-success / utility numbers separately. The figures above are local deterministic simulation outputs and are **not** Hanzo expectations until that reproduction is complete.
