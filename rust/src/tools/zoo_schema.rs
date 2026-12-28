//! Shared schema, species list, and action catalog for the canonical `zoo` MCP tool.
//! Mirrors `src/tools/zoo-schema.ts` 1-to-1.

use serde_json::{json, Value};

/// The 10 canonical AI species in the Hanzo Model Zoo.
pub const ZOO_SPECIES: &[&str] = &[
    "zen", "kai", "enso", "sekai", "jin", "satori", "zoo", "search", "guard", "agents",
];

/// All 23 actions supported by the `zoo` tool.
pub const ZOO_ACTIONS: &[&str] = &[
    "overview",
    "families",
    "family",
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
    "runs",
    "datasets",
    "commons",
    "memory_banks",
    "federated",
    "chain",
    "health",
    "dashboard_url",
];

/// Canonical tool description for `zoo`.
pub const ZOO_DESCRIPTION: &str = "Hanzo Model Zoo (/v1/zoo/*) across all 10 AI species (zen 1-8, kai, enso, sekai, jin, satori, zoo, search, guard, agents): overview, families, family, generation, update_generation (PUT), post_update (POST), claim (POST), renew (POST), release (POST), release_index (GET), audit (POST), confirm (POST), updates, models, model, runs, datasets, commons, memory_banks, federated, chain, health, dashboard_url (dashboard + native ZAP /v1/zap & /v1/ws realtime event bus).";

/// Full MCP tool schema for `zoo`.
pub fn zoo_schema() -> Value {
    json!({
        "name": "zoo",
        "description": ZOO_DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ZOO_ACTIONS,
                    "description": "Zoo action: overview | families | family | generation | update_generation | post_update | claim | renew | release | release_index | audit | confirm | updates | models | model | runs | datasets | commons | memory_banks | federated | chain | health | dashboard_url"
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
                    "description": "Resource identifier (required for model; optional for commons and memory_banks)"
                },
                "org": {
                    "type": "string",
                    "description": "Optional organization slug (forwarded as X-Org-Id header, query/body scope, and ZAP realtime subject prefix t-<org>-zoo.{public,private})"
                },
                "include_private": {
                    "type": "boolean",
                    "description": "Include private/internal species, generations, models, runs, updates, or release index rows (requires auth)"
                },
                "q": {
                    "type": "string",
                    "description": "Free-text search query (families, models)"
                },
                "status": {
                    "type": "string",
                    "description": "Status filter (models, release_index)"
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
                    "description": "Maximum number of records to return (updates, runs)"
                },
                "cursor": {
                    "type": "string",
                    "description": "Pagination cursor (runs)"
                },
                "stage": {
                    "type": "string",
                    "description": "Generation lifecycle stage (update_generation)"
                },
                "summary": {
                    "type": "string",
                    "description": "Generation summary text (update_generation)"
                },
                "owner": {
                    "type": "string",
                    "description": "Generation owner handle/team (update_generation)"
                },
                "visibility": {
                    "type": "string",
                    "description": "Visibility scope: public | private | internal (update_generation, post_update)"
                },
                "bf16_gates_passed": {
                    "type": "integer",
                    "description": "Number of BF16 master gates passed (update_generation)"
                },
                "quant_gates_passed": {
                    "type": "integer",
                    "description": "Number of quantized/QAT gates passed (update_generation)"
                },
                "gate_total": {
                    "type": "integer",
                    "description": "Total gate checks in the release program (update_generation)"
                },
                "gate_program": {
                    "type": "string",
                    "description": "Gate verification program identifier, e.g. hanzo-gate (update_generation, audit)"
                },
                "sha256_verified": {
                    "type": "boolean",
                    "description": "Whether release artifact SHA-256 checksums are verified (update_generation)"
                },
                "blockers": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Active release blockers (update_generation)"
                },
                "formats": {
                    "type": ["array", "object"],
                    "items": {},
                    "description": "Serving formats list or format map (update_generation)"
                },
                "links": {
                    "type": "object",
                    "description": "Key-value reference links such as repo, hf, paper, dashboard (update_generation)"
                },
                "notes": {
                    "type": "string",
                    "description": "Additional engineering notes (update_generation)"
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
                },
                "holder": {
                    "type": "string",
                    "description": "Generation lease holder identifier (claim, renew, release, update_generation)"
                },
                "work": {
                    "type": "string",
                    "description": "Work item or task description for the lease (claim, renew)"
                },
                "node": {
                    "type": "string",
                    "description": "Compute node name, e.g. dgx, halo, spark (claim)"
                },
                "job_id": {
                    "type": "string",
                    "description": "Science/Fleet job ID associated with the lease (claim, renew)"
                },
                "ttl_seconds": {
                    "type": "integer",
                    "description": "Lease duration in seconds (claim, renew)"
                },
                "track": {
                    "type": "string",
                    "description": "Evaluation or training track, e.g. weight_only, adaptive_zen8 (claim, renew, release, audit)"
                },
                "force": {
                    "type": "boolean",
                    "description": "Force lease takeover or release (claim, release)"
                },
                "fencing_token": {
                    "type": ["integer", "string"],
                    "description": "Monotonic lease fencing token (required for renew; optional for release, update_generation)"
                },
                "confirmed": {
                    "type": "boolean",
                    "description": "Confirmation filter (release_index) or confirmation state (confirm)"
                },
                "artifact_key": {
                    "type": "string",
                    "description": "Release artifact identifier, e.g. bf16-master, nvfp4, ptq1_0 (required for audit, confirm)"
                },
                "format": {
                    "type": "string",
                    "description": "Serving weight format, e.g. bf16, nvfp4, mlx-4bit, ptq1_0 (audit)"
                },
                "hf_repo": {
                    "type": "string",
                    "description": "Hugging Face repository slug, e.g. zenlm/zen7-35b-a3b (audit)"
                },
                "hf_revision": {
                    "type": "string",
                    "description": "Hugging Face revision commit SHA or ref (audit)"
                },
                "weight_sha256": {
                    "type": "string",
                    "description": "Verified SHA-256 digest of model weights (required for audit, confirm)"
                },
                "hf_sha256_match": {
                    "type": "boolean",
                    "description": "Whether weight_sha256 matches the Hugging Face revision (audit)"
                },
                "gates_passed": {
                    "type": "integer",
                    "description": "Number of release gates passed for this artifact (audit)"
                },
                "gates_total": {
                    "type": "integer",
                    "description": "Total release gates evaluated for this artifact (audit)"
                },
                "decode_tok_s": {
                    "type": "number",
                    "description": "Measured decode throughput in tokens/sec (audit)"
                },
                "ttft_ms": {
                    "type": "number",
                    "description": "Measured time-to-first-token in milliseconds (audit)"
                },
                "peak_vram_gib": {
                    "type": "number",
                    "description": "Measured peak GPU VRAM footprint in GiB (audit)"
                },
                "checks": {
                    "type": ["array", "object"],
                    "items": {},
                    "description": "Individual audit/gate check records or map (audit)"
                },
                "note": {
                    "type": "string",
                    "description": "Confirmation sign-off note (confirm)"
                }
            },
            "required": ["action"]
        }
    })
}
