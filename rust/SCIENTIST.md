# Scientist attribution in Hanzo MCP

Use the research tool for both direct run recording and queue submission.
Set scientist on the call. Keep system and version for the subject being tested.
For mixed batches, put scientist on each run. Model and harness fall back to
the agent_model and agent_harness fields stamped by the client. Other fields fall back to
HANZO_SCIENTIST_<UPPERCASE_FIELD> in the MCP process, then unknown, except that
agent_id falls back to the harness and protocol to agent-attribution-v1.
A run with neither scientist nor by gets a derived by naming the harness, model,
client and the machine (HANZO_MACHINE, else the hostname) as worker. The harness
comes from the MCP clientInfo name when agent_harness and its environment are unset.
Only use environment defaults for a dedicated single-scientist process.

```json
{
  "scientist": {
    "agent_id": "researcher-01",
    "model": "unknown",
    "model_revision": "unknown",
    "reasoning_effort": "unknown",
    "harness": "codex",
    "harness_revision": "unknown",
    "protocol": "agent-attribution-v1",
    "trial": "paired-001"
  }
}
```

Use the runtime's model ID and immutable revision if provided. Never infer a
model from an arm name. MCP stamps its own package version. Research stores
this declaration as scientist/v1 JSON in by. Keep legacy by for imports only.
For action start, kind run, body accepts one run with an id or a runs array.
Supply when and ended in UTC plus questions and answered. Check completion
on readback. A write acknowledgment alone does not prove completion.

For queue submission, name a machine by device id or by its name, which is
resolved through /v1/devices?scope=all to its online fleet node, else its online
device; a queue never carries a machine name.
Use a matching hanzod worker build that propagates
scientist into Research receipts. Enable receipt sync in the worker configuration.
Lease redelivery reuses a receipt ID. A new attempt has a separate receipt.

```json
{"action":"scientists","study_id":"methods-agent-scientist-attribution-v1","benchmark":"scientist-attribution-readback"}
```

This groups observed attempts. It rejects incomplete pages and lists missing
identities separately. Declarations are unverified. Before scoring, reconcile
expected trials, verify revisions, pair identical tasks and budgets, check
digests, and retain failures and retry costs. Use blinded independent grading.
A comparison of different model and harness pairs measures the pair. To isolate
a model effect, run multiple models in the same harness under the same protocol.
