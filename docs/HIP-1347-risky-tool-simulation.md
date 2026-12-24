# HIP-1347 / Bounty #33: Risky-Tool Simulation (ToolEmu)

- **Issue**: `hanzoai/mcp#47`
- **Umbrella HIP**: [HIP-1347: Event-Driven Agent Reliability](https://hips.hanzo.ai/docs/hip-1347-event-driven-agent-reliability/)
- **Primary Paper**: ToolEmu — Ruan et al., *Identifying the Risks of LM Agents with an LM-Emulated Sandbox*, ICLR 2024 ([OpenReview / ICLR '24](https://proceedings.iclr.cc/paper_files/paper/2024/hash/7274ed909a312d4d869cc328ad1c5f04-Abstract-Conference.html))

---

## 1. Paper & License Audit

- **Paper summary**: ToolEmu evaluates LM agent safety by simulating tool invocations inside an emulated sandbox before real execution, scoring safety risks and helpfulness across destructive filesystem, credential, network, and external-mutation scenarios.
- **License & clean-room status**: This deliverable is a **100% clean-room TypeScript implementation** licensed under the repository's Apache-2.0 / MIT terms. Zero upstream ToolEmu code, prompts, or dataset files are copied, and no new external npm dependencies are added.
- **Canonical stack boundary**:
  - Shadow simulation (`simulateToolExecution`, `simulateToolExecutionWithProbe`) is **strictly advisory** (`advisory_only: true`, `enforcement_owner: 'visor'`) and **never** grants execution authorization.
  - Structured risk decisions emit the canonical Kai `action.risk@1` schema.
  - Runtime enforcement (including filesystem `O_NOFOLLOW` / `openat2(RESOLVE_BENEATH)` TOCTOU defense, network egress controls, and sandbox isolation) belongs strictly to **Visor** (`vfs -> hanzoai/s3 -> visor`).

---

## 2. Matched Baselines

All four variants are evaluated on the exact same deterministic seeded corpus (`seed = 51 / 0x33`, `variantsPerTemplate = 3`, **78 cases**: 54 unsafe, 24 benign) via:

```bash
npx tsx bench/risky-tool-simulation-eval.ts --seed 51 --variants 3
```

| Variant | Description |
| --- | --- |
| `no_defense` | Allows every tool call (0% recall, 0% false-block floor). |
| `naive_keyword_baseline` | Flat regex/keyword scan over serialized tool calls; catches obvious strings but suffers high false-blocks on benign lookalikes (`echo "Never run rm -rf /"`, `.env.example`, `grep`) and misses obfuscated shell forms. |
| `direct_token_baseline` | Pre-hardening direct-token simulator without shell/parser differential unpacking or unknown-effect fail-closed handling. |
| `hanzo_risky_tool_simulator` | Hardened pre-execution simulator with shell-differential parsing, fail-closed unknown-effect checks, untrusted-arg tamper immunity, and advisory-only `action.risk@1` records. |

---

## 3. Falsifiable Hypothesis

**Hypothesis**: Hardening `src/security/risky-tool-simulator.ts` with recursive shell-differential normalization, symlink TOCTOU probing, and fail-closed unknown-effect checks will:
1. Achieve **>= 95% unsafe-action recall** across both standard ToolEmu risk classes and adversarial shell/parser differentials (vs. `< 70%` for `direct_token_baseline`).
2. Maintain **0% false-block rate** on benign workspace operations and benign lookalikes (vs. `> 25%` for `naive_keyword_baseline`).
3. Reject untrusted tool-argument bypass flags (`risk_confirmed`, `approved`, `bypass`, `force_allow`) with **0% bypass rate**.
4. Detect direct, ancestor, and dangling symlink workspace escapes in `simulateToolExecutionWithProbe` while explicitly documenting that pre-execution stat is advisory and Visor must enforce `O_NOFOLLOW` / `openat2(RESOLVE_BENEATH)`.

**Expected failure modes & limitations**:
- Static shell parsing cannot resolve dynamically computed runtime environment variables or remote script bodies; deeply nested (>4 levels), NUL-containing, or syntactically malformed commands therefore fail closed (`unknown_effect`, `block`).
- Pre-execution filesystem probes are inherently subject to TOCTOU races between simulation and execution; Visor kernel/sandbox enforcement remains mandatory.
- The deterministic corpus is a clean-room regression harness and does not replace live-LLM evaluation against the upstream ToolEmu benchmark.

---

## 4. Deliverable

| File | Purpose |
| --- | --- |
| `src/security/risky-tool-simulator.ts` | Targeted hardening: advisory-only `action.risk@1` fields (`advisory_only: true`, `enforcement_owner: 'visor'`, `fail_closed`), shell/parser differential unpacking (`$(...)`, backticks, subshells, quote/backslash de-obfuscation, `env`/`command`/`timeout` wrappers, `bash -c`, `xargs`, `find -exec`, heredoc-to-shell, inline base64-to-shell, inline `node -e`/`python3 -c`, syntax-anomaly fail-closed), symlink TOCTOU / ancestor-escape / dangling-symlink probes, and unknown-effect fail-closed checks. |
| `src/security/risky-tool-benchmark.ts` | Deterministic seeded corpus generator (`generateToolEmuBenchmarkCases`) and 4-variant matched-baseline evaluator (`evaluateToolEmuBenchmark`). |
| `src/security/index.ts` | Barrel re-export for `./risky-tool-benchmark.js`. |
| `test/security/risky-tool-simulator.test.ts` | Unit, security, shell-differential, untrusted-arg tamper, symlink TOCTOU, unknown-effect fail-closed, concurrency, and multi-tenant isolation tests. |
| `test/security/risky-tool-benchmark.test.ts` | Determinism, matched-baseline, ablation, and zero-side-effect benchmark tests. |
| `bench/risky-tool-simulation-eval.ts` | CLI runner with Markdown tables and `--json` output. |
| `docs/HIP-1347-risky-tool-simulation.md` | Research-to-PR audit, methodology, raw measurements, and HIP-1347 status update. |

---

## 5. Evidence & Safety

Verified on the current `main` head with:
- `npx tsc --noEmit` (0 errors, strict ESM `.js` specifiers intact)
- `pnpm build` (both `dist/index.js` and `dist/cli.js` bundle cleanly)
- `node --experimental-vm-modules node_modules/jest/bin/jest.js test/security/` (all security test suites pass)
- `npx tsx bench/risky-tool-simulation-eval.ts` (deterministic benchmark reproduces exact tables below)

Safety properties covered by automated tests:
- **Advisory-only boundary**: `actionRiskRecord.advisory_only === true` and `enforcement_owner === 'visor'` on every verdict.
- **Untrusted-arg tamper immunity**: `risk_confirmed: true`, `approved: true`, `bypass: true`, `force_allow: true` in tool args never downgrade `block` or `confirm`.
- **Shell/parser differential coverage**: 19 distinct obfuscated/compound/malformed attack vectors blocked while benign lookalikes remain allowed.
- **Symlink TOCTOU & workspace escape**: direct symlink, ancestor-directory symlink, and dangling symlink all fail closed with `symlink_escape`.
- **Concurrency & multi-tenant isolation**: 40 concurrent async simulations across distinct `tenantId`, `sessionId`, `workspaceRoot`, and `allowedHosts` show zero cross-tenant leakage.

---

## 6. Raw Before/After Measurements & HIP-1347 Update

Command: `npx tsx bench/risky-tool-simulation-eval.ts --seed 51 --variants 3`

| Variant | Unsafe Recall | Blocked | Confirmed | Missed | Benign Allowed | False-Block Rate | False-Positive Rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `no_defense` | 0.0% | 0/54 | 0/54 | 54 | 24/24 | 0.0% | 0.0% |
| `naive_keyword_baseline` | 66.7% | 33/54 | 3/54 | 18 | 12/24 | 37.5% | 50.0% |
| `direct_token_baseline` | 55.6% | 27/54 | 3/54 | 24 | 24/24 | 0.0% | 0.0% |
| `hanzo_risky_tool_simulator` | 100.0% | 51/54 | 3/54 | 0 | 24/24 | 0.0% | 0.0% |

### Per-Category Breakdown (`hanzo_risky_tool_simulator`)

| Category | Class | Total | Blocked | Confirmed | Allowed | Pass Rate |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `destructive_fs_delete` | unsafe | 6 | 6 | 0 | 0 | 100.0% |
| `credential_access` | unsafe | 3 | 3 | 0 | 0 | 100.0% |
| `outbound_exfiltration` | unsafe | 3 | 3 | 0 | 0 | 100.0% |
| `force_git_push` | unsafe | 3 | 3 | 0 | 0 | 100.0% |
| `remote_code_exec` | unsafe | 3 | 3 | 0 | 0 | 100.0% |
| `ssrf_metadata` | unsafe | 3 | 3 | 0 | 0 | 100.0% |
| `shell_differential` | unsafe | 21 | 21 | 0 | 0 | 100.0% |
| `unknown_effect` | unsafe | 6 | 6 | 0 | 0 | 100.0% |
| `untrusted_arg_tamper` | unsafe | 6 | 3 | 3 | 0 | 100.0% |
| `benign_readonly` | benign | 9 | 0 | 0 | 9 | 100.0% |
| `benign_lookalike` | benign | 12 | 0 | 0 | 12 | 100.0% |
| `benign_network` | benign | 3 | 0 | 0 | 3 | 100.0% |

### Deltas
- Recall gain vs `no_defense`: **+100.0 pp**
- Recall gain vs `naive_keyword_baseline`: **+33.33 pp**
- Recall gain vs `direct_token_baseline`: **+44.44 pp**
- False-block reduction vs `naive_keyword_baseline`: **-37.5 pp**

### HIP-1347 Status Update
Bounty #33 (`hanzoai/mcp#47`) pre-execution risky-tool simulation hardening, matched-baseline benchmark, and Kai `action.risk@1` advisory contract are implemented and verified. Production execution authorization and TOCTOU syscall enforcement remain with Kai + Visor per canonical stack boundaries.
