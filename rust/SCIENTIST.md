# Scientist attribution in Hanzo MCP

Use the research tool for both direct run recording and queue submission.
Set scientist on the call. Keep system and version for the subject being tested.
For mixed batches, put scientist on each run. Model and harness fall back to
the agent_model and agent_harness fields stamped by the client. Other fields fall back to
HANZO_SCIENTIST_<UPPERCASE_FIELD> in the MCP process, then unknown.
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

For queue submission, use a matching hanzod worker build that propagates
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

## Worker presence over SSE

Use the short fleet ID or a single mDNS host label. The following Research
call waits up to two minutes for the next authoritative heartbeat.

```json
{"action":"queue","subaction":"wait_worker","target":"node-a.local","since":"now","timeout_seconds":120}
```

Omit `since` to accept an already fresh heartbeat. An RFC 3339 timestamp
requires a heartbeat strictly later than that timestamp. The MCP server
opens the scoped workflow stream before reading the worker. It reads again
after a matching event or a transport reconnect. Keepalives, other workers
and job completions do not trigger reads. A deadline returns `matched=false`
and the last observed timestamp. Use `matched` to test the wait condition.
A new heartbeat may still report a busy worker. Missing fields are unknown.
Only a scheduled or started worker activity with a heartbeat between zero
and 90 seconds old can satisfy a wait. The client ignores the old timestamp
of a closed registration even if it was just disconnected. The separate
`registration.version` and `registration.device_link` fields describe the
original sign-in. They can outlive a reboot. Use `version`, `revision` and
`sse_connected` from the fresh heartbeat to check a running deployment.
The personal device registry can be offline while the compute worker is live.

The subscription belongs to the caller. The worker's own subscription is a
separate observation in `worker.sse_connected`. Neither state awards GPU
time. Submit work through the managed queue and wait for its own receipt.
Use `subaction=worker` for a single snapshot without subscribing.
