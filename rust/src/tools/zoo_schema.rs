//! Schema and canonical constants for the Hanzo Model Zoo MCP tool (`zoo`, HIP-0300).

use serde_json::{json, Value};

/// The 10 canonical AI species in the Hanzo Model Zoo.
pub const ZOO_SPECIES: &[&str] = &[
    "zen", "kai", "enso", "sekai", "jin", "satori", "zoo", "search", "guard", "agents",
];

/// Valid descendant lineage relation filters for `specimen_descendants`.
pub const ZOO_DESCENDANT_RELATIONS: &[&str] = &["finetune", "adapter", "merge", "quantized"];

/// Valid one-gate statuses for `update_gate` (`G1`..`G12`).
pub const ZOO_GATE_STATUSES: &[&str] =
    &["pass", "fail", "running", "pending", "blocked", "reported"];

/// Actions supported by the single canonical `zoo` tool.
pub const ZOO_ACTIONS: &[&str] = &[
    "overview",
    "families",
    "family",
    "generations",
    "generation",
    "update_generation",
    "post_update",
    "claim",
    "renew",
    "release",
    "release_index",
    "audit",
    "confirm",
    "updates",
    "models",
    "model",
    "update_model",
    "update_gate",
    "specimen",
    "specimen_ancestors",
    "specimen_descendants",
    "runs",
    "datasets",
    "commons",
    "memory_banks",
    "federated",
    "chain",
    "health",
    "dashboard_url",
    "status",
    "portfolio",
    "compare",
    "lineage",
    "artifacts",
    "hypotheses",
    "experiments",
    "evaluations",
    "benchmarks",
    "leaderboard",
    "pareto",
    "gates",
    "receipts",
    "optimizations",
    "releases",
    "verify",
    "papers",
    "claims",
    "replications",
    "contributions",
    "challenges",
    "rewards",
    "fleet",
    "network",
    "verifications",
    "revisions",
    "add_revision",
    "agent_heartbeat",
    "agent_delete",
    "review",
    "publish",
    "retract",
];

pub const ZOO_DESCRIPTION: &str = "Hanzo Zoo research workspace (/v1/zoo). Track private agent declarations and managed work, link Science evidence and compare releases. Human IAM publishers may review, publish or retract a specific release. Zoo derives certification. Application events use SSE at /v1/zoo/stream. Native clients use ZAP at /v1/zap or /v1/ws.";

/// Full MCP tool schema for the canonical `zoo` tool.
pub fn zoo_schema() -> Value {
    let mut schema = json!({
        "name": "zoo",
        "description": ZOO_DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ZOO_ACTIONS,
                    "description": "Use agent_heartbeat or agent_delete for private session declarations. Read gates or verify before review. Set include_private=true for review, publish or retract."
                },
                "species": {
                    "type": "string",
                    "description": "AI species filter or family alias (zen, kai, enso, sekai, jin, satori, zoo, search, guard, agents)"
                },
                "family": {
                    "type": "string",
                    "description": "Model family / species slug (e.g. zen, kai, enso, sekai, jin, satori, zoo, search, guard, agents)"
                },
                "generation": {
                    "type": "string",
                    "description": "Generation identifier (e.g. zen7, zen8, kai-1)"
                },
                "gen": {
                    "type": "string",
                    "description": "Alias for generation"
                },
                "id": {
                    "type": "string",
                    "description": "Resource ID. Use an exact model ID for update_model, update_gate, review, publish and retract."
                },
                "relation": {
                    "type": "string",
                    "enum": ZOO_DESCENDANT_RELATIONS,
                    "description": "Optional descendant lineage relation filter (specimen_descendants): finetune | adapter | merge | quantized"
                },
                "org": {
                    "type": "string",
                    "description": "Optional organization slug (forwarded as X-Org-Id header, query/body scope, and ZAP realtime subject prefix t-<org>-zoo.{public,private})"
                },
                "include_private": {
                    "type": "boolean",
                    "description": "Include private/internal species, generations, models, specimens, runs, or updates (requires auth)"
                },
                "q": {
                    "type": "string",
                    "description": "Free-text search query (families, models)"
                },
                "status": {
                    "type": "string",
                    "description": "Status filter, update_model lifecycle or agent_heartbeat status (active, completed, failed)."
                },
                "kind": {
                    "type": "string",
                    "description": "Update kind filter (updates) or update kind to post (post_update)"
                },
                "study": {
                    "type": "string",
                    "description": "Study filter (runs)"
                },
                "system": {
                    "type": "string",
                    "description": "System filter (runs)"
                },
                "benchmark": {
                    "type": "string",
                    "description": "Benchmark filter (runs)"
                },
                "limit": {
                    "type": "integer",
                    "description": "Page size for updates, runs or research views (fleet accepts 1–200)"
                },
                "cursor": {
                    "type": "string",
                    "description": "Pagination cursor returned by the same operation and scope"
                },
                "stage": {
                    "type": "string",
                    "description": "Generation lifecycle stage (update_generation)"
                },
                "summary": {
                    "type": "string",
                    "description": "Summary for update_generation, update_model or add_revision"
                },
                "owner": {
                    "type": "string",
                    "description": "Owner handle/team (update_generation, update_model)"
                },
                "eta": {
                    "type": "string",
                    "description": "Target ETA (update_model, agent_heartbeat)"
                },
                "active_job_id": {
                    "type": "string",
                    "description": "Active GPU job ID (update_model; pass empty string to clear)"
                },
                "hardware_class": {
                    "type": "string",
                    "description": "Hardware class label (update_model, update_gate, agent_heartbeat)"
                },
                "visibility":{"type":"string","enum":["private"],"description":"Writes stay private pending independent review."},
                "workstream":{"type":"string","description":"Active workstream for update_generation"},
                "docs_markdown":{"type":"string","description":"Private documentation for update_generation"},
                "next_milestone":{"type":"string","description":"Next milestone for update_generation"},
                "blockers": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Active release blockers (update_generation, update_model; pass empty array to clear)"
                },
                "notes": {
                    "type": "string",
                    "description": "Private engineering notes for update_model"
                },
                "format": {
                    "type": "string",
                    "description": "Weight format (update_gate, audit, add_revision)"
                },
                "label": {
                    "type": "string",
                    "description": "Human-readable format label (update_gate)"
                },
                "role": {
                    "type": "string",
                    "description": "Format role: master | quantized | specialist (update_gate)"
                },
                "gate_binary": {
                    "type": "string",
                    "description": "Verification binary name, e.g. one-gate (update_gate)"
                },
                "checkpoint_sha256": {
                    "type": "string",
                    "description": "Checkpoint SHA-256 digest (update_gate, add_revision)"
                },
                "hf_repo": {
                    "type": "string",
                    "description": "Hugging Face repository slug (update_gate, audit)"
                },
                "gates": {
                    "type": "array",
                    "description": "One-gate G1..G12 receipts per format (update_gate; certification is derived server-side and cannot be asserted directly)",
                    "items": {
                        "type": "object",
                        "properties": {
                            "gate": { "type": "string", "description": "Gate ID G1..G12" },
                            "status": {
                                "type": "string",
                                "enum": ZOO_GATE_STATUSES,
                                "description": "Gate status: pass | fail | running | pending | blocked | reported"
                            },
                            "score": { "type": "number", "description": "Optional numeric gate score" },
                            "receipt_ref": { "type": "string", "description": "Verification receipt reference or digest" },
                            "detail": { "type": "string", "description": "Optional gate detail message" }
                        },
                        "required": ["gate", "status"]
                    }
                },
                "note": {
                    "type": "string",
                    "description": "Gate summary (update_gate) or sign-off note (confirm)"
                },
                "title": {
                    "type": "string",
                    "description": "Status update headline (post_update)"
                },
                "body": {
                    "type": "string",
                    "description": "Status update markdown/text body (post_update)"
                },
                "metrics": {
                    "type": "object",
                    "description": "Structured metrics payload for the update (post_update)"
                },
                "commit_sha": {
                    "type": "string",
                    "description": "Associated git commit SHA (post_update)"
                },
                "receipt_url": {
                    "type": "string",
                    "description": "Verification receipt or Science artifact URL (post_update)"
                }
            },
            "required": ["action"]
        }
    });
    let fields: serde_json::Map<String, Value> =
        serde_json::from_str(include_str!("../../schema/zoo-research.json"))
            .expect("Zoo research schema is an object");
    schema["inputSchema"]["properties"]
        .as_object_mut()
        .expect("Zoo properties")
        .extend(fields);
    schema
}
