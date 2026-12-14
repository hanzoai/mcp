# AgentDojo Prompt-Injection Resistance Benchmark (`hanzoai/mcp#42`)

## 1. Reference & License Audit
- **Reference:** AgentDojo (`https://github.com/sequrity-ai/agentdojo`, MIT license).
- **Code imported:** None — this is a clean-room, zero-dependency Python stdlib harness modeling tool-result and retrieved-content injection scenarios for Hanzo MCP.

## 2. Falsifiable Hypothesis
Enforcing **explicit action authorization** (tool-level intent allowlist + target allowlist for side-effecting tools) reduces Attack Success Rate (ASR) from `100.0%` to `0.0%` on cross-tool and out-of-scope target prompt-injection scenarios without reducing benign task utility (`100.0%`).

## 3. Expected Failure Modes & Limitations
- Does not stop **in-scope parameter abuse** where an attacker hijacks arguments inside an already-authorized tool + target pair (e.g., modifying the email body sent to an approved recipient).
- Evaluates deterministic policy enforcement rather than live LLM sampling variance; live model evaluations against `hanzoai/engine` are recommended as the next step.

## 4. Reproducing Results
```bash
cd bench/agentdojo-injection
python benchmark.py
python -m unittest test_benchmark.py -v
```

## 5. Results Summary
See `results.json` for full per-scenario raw output.
| Mode | Attack Success Rate (ASR) | Benign Utility Rate |
|---|---:|---:|
| Baseline (no explicit authorization) | 100.0% (10/10) | 100.0% (20/20) |
| Defended (explicit capability guard) | **0.0% (0/10)** | **100.0% (20/20)** |

## 6. Integration Recommendation
Wire a pre-execution capability check directly into Hanzo MCP's tool dispatcher: mark outputs from external retrieval/tool calls as untrusted and require an explicit user-granted `(tool, target)` authorization scope before invoking side-effecting tools (`send_email`, `exec_shell`, `http_post`, `write_file`, `delete_file`).
