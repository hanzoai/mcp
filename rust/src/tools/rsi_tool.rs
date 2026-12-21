//! Native Hanzo RSI (`rsi`) MCP tool — pure-Rust delegation to the standalone
//! `hanzo-rsi` crate enforcing HIP-0369 §14 immutable safety boundaries across
//! all 7 orthogonal fail-closed primitives:
//! `corpus`, `probe`, `edit`, `quant`, `memory`, `harness`, `eval`.

use std::path::PathBuf;

use anyhow::Result;
use async_trait::async_trait;
use hanzo_rsi::{execute_rsi_tool, is_rsi_tool, RsiExecCtx, RSI_PRIMITIVE_TOOLS};
use serde_json::{json, Map, Value};

use super::{envelope_err, envelope_ok, no_verb};
use crate::{MCPTool, ToolResult};

/// Non-canonical spellings refused in one line pointing at the canonical RSI primitive.
const RSI_MEANT: &[(&str, &str)] = &[
    ("data", "use `corpus`"),
    ("decontam", "use `corpus` with op=\"decontam\""),
    ("inspect", "use `corpus` or `harness` with op=\"inspect\""),
    ("mcnemar", "use `eval` with op=\"mcnemar\""),
    ("wilson", "use `eval` with op=\"wilson\""),
    ("hmem", "use `memory`"),
    ("snapshot", "use `edit` or `harness` with op=\"snapshot\""),
    ("rollback", "use `edit` or `harness` with op=\"rollback\""),
];

pub struct RsiTool;

impl RsiTool {
    pub fn new() -> Self {
        Self
    }

    pub fn schema() -> Value {
        json!({
            "name": "rsi",
            "description": "Hanzo Recursive Self-Improvement (RSI) & neural-hacking toolkit enforcing HIP-0369 §14 immutable safety boundaries across 7 fail-closed primitives: corpus (inspect, verify_manifest, decontam), probe (identity, models, checkpoint_sha, spectrum), edit (snapshot, rollback, nullspace_check, freeze_verify), quant (parity_check, format_audit), memory (HMEM 2.0 5-timescale recall, store, invalidate, list, verify), harness (reversible inspect, diff, propose, snapshot, rollback, validate), eval (strictly read-only mcnemar, wilson, verify_receipt, m4_check).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": RSI_PRIMITIVE_TOOLS,
                        "description": "Canonical RSI primitive: corpus | probe | edit | quant | memory | harness | eval (HIP-0369 §14)."
                    },
                    "op": {
                        "type": "string",
                        "description": "Primitive operation (corpus: inspect|verify_manifest|decontam; probe: identity|models|checkpoint_sha|spectrum; edit: snapshot|rollback|nullspace_check|freeze_verify; quant: parity_check|format_audit; memory: recall|store|invalidate|list|verify; harness: inspect|diff|propose|snapshot|rollback|validate; eval: mcnemar|wilson|verify_receipt|m4_check)."
                    },
                    "workspace": {
                        "type": "string",
                        "description": "Workspace root directory (defaults to current working directory)."
                    },
                    "sandbox_mode": {
                        "type": "string",
                        "default": "workspace-write",
                        "description": "Execution sandbox confinement mode (default: workspace-write)."
                    },
                    "checkpoint_sha256": {
                        "type": "string",
                        "description": "Optional pinned checkpoint SHA-256 for attribution."
                    },
                    "args": {
                        "type": "object",
                        "description": "Optional nested primitive parameter object (merged with top-level primitive fields)."
                    },
                    "path": { "type": "string", "description": "Workspace file or directory path." },
                    "paths": { "description": "Path list for edit snapshot/freeze_verify." },
                    "manifest_path": { "type": "string", "description": "Manifest JSON path (corpus verify_manifest)." },
                    "cert_path": { "type": "string", "description": "Certificate JSON path (corpus verify_manifest)." },
                    "sealed_path": { "type": "string", "description": "Sealed benchmark path (corpus decontam)." },
                    "sealed_paths": { "type": "array", "items": { "type": "string" }, "description": "Multiple sealed benchmark paths (corpus decontam)." },
                    "sealed_texts": { "type": "array", "items": { "type": "string" }, "description": "Inline sealed texts (corpus decontam)." },
                    "ngram_n": { "type": "integer", "minimum": 5, "maximum": 64, "description": "Exact N-gram width (default: 13)." },
                    "engine_url": { "type": "string", "description": "Engine-direct URL (probe identity/models; refuses gateway aliases per HIP-0369 §14)." },
                    "expected_sha256": { "type": "string", "description": "Expected checkpoint SHA-256 (probe identity)." },
                    "matrix": { "type": "array", "description": "2D matrix for spectrum analysis (probe spectrum)." },
                    "values": { "type": "array", "description": "1D activation vector for spectrum analysis (probe spectrum)." },
                    "expert_counts": { "type": "array", "description": "MoE expert routing counts for load-balance collapse check (probe spectrum)." },
                    "snapshot_id": { "type": "string", "description": "Content-addressed MVCC snapshot ID (edit/harness rollback)." },
                    "baseline": { "type": "object", "description": "Baseline frozen tensor SHA-256 map (edit freeze_verify)." },
                    "after": { "type": "object", "description": "Post-edit tensor SHA-256 map (edit freeze_verify)." },
                    "delta": { "type": "array", "description": "Weight update vector/matrix (edit nullspace_check; zero-delta rejected)." },
                    "preserved_basis": { "type": "array", "description": "Basis vectors defining preserved subspace (edit nullspace_check)." },
                    "projector": { "type": "array", "description": "Projection matrix onto preserved subspace (edit nullspace_check)." },
                    "max_drift": { "type": "number", "description": "Maximum allowed null-space drift (default: 1e-12)." },
                    "reference": { "type": "array", "description": "Reference BF16 tensor values (quant parity_check)." },
                    "quantized": { "type": "array", "description": "Quantized tensor values (quant parity_check)." },
                    "format": { "type": "string", "description": "Quantization format label (quant parity_check)." },
                    "min_snr_db": { "type": "number", "description": "Minimum required SNR in dB (quant parity_check)." },
                    "max_kl": { "type": "number", "description": "Maximum allowed Forward KL divergence (quant parity_check)." },
                    "id": { "type": "string", "description": "Memory record ID (memory invalidate)." },
                    "timescale": {
                        "type": "string",
                        "enum": ["ephemeral", "session", "project", "skill", "canonical"],
                        "description": "HMEM 2.0 timescale (memory store/recall/list)."
                    },
                    "content": { "type": "string", "description": "Memory content (memory store; refuses sealed benchmark text per HIP-0369 §14)." },
                    "query": { "type": "string", "description": "Recall query (memory recall)." },
                    "provenance": { "type": "string", "description": "Provenance URI or run ID (memory store)." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Memory tags (memory store)." },
                    "confidence": { "type": "number", "description": "Confidence level (eval wilson or memory store)." },
                    "reason": { "type": "string", "description": "Tombstone invalidation reason (memory invalidate)." },
                    "limit": { "type": "integer", "description": "Maximum memory items returned (memory recall/list)." },
                    "patch": { "type": "object", "description": "Allowlisted harness patch (harness diff/propose/validate; refuses HIP-0369 §14 immutable keys)." },
                    "proposal_id": { "type": "string", "description": "Harness proposal ID." },
                    "apply": { "type": "boolean", "description": "Whether harness propose applies after validation." },
                    "a": { "type": "integer", "description": "McNemar cell a: both pass (eval mcnemar)." },
                    "b": { "type": "integer", "description": "McNemar cell b: baseline pass, candidate fail (eval mcnemar)." },
                    "c": { "type": "integer", "description": "McNemar cell c: baseline fail, candidate pass (eval mcnemar)." },
                    "d": { "type": "integer", "description": "McNemar cell d: both fail (eval mcnemar)." },
                    "arm_a": { "type": "array", "description": "Paired boolean/0-1 vector for baseline arm (eval mcnemar)." },
                    "arm_b": { "type": "array", "description": "Paired boolean/0-1 vector for candidate arm (eval mcnemar)." },
                    "passed": { "type": "integer", "description": "Number of passed items (eval wilson)." },
                    "total": { "type": "integer", "description": "Total number of items (eval wilson)." },
                    "receipt": { "type": "object", "description": "Eval receipt object (eval verify_receipt)." },
                    "baseline_w0_sha256": { "type": "string", "description": "Baseline W_0 checkpoint SHA-256 (eval m4_check)." },
                    "candidate_w0_sha256": { "type": "string", "description": "Candidate W_0 checkpoint SHA-256 (eval m4_check)." },
                    "candidate_checkpoint_sha256": { "type": "string", "description": "Post-update candidate checkpoint SHA-256 (eval m4_check)." },
                    "delta_l2": { "type": "number", "description": "L2 norm of weight delta (eval m4_check; must be > 0)." },
                    "retention_delta": { "type": "number", "description": "Retention delta on anchor suite (eval m4_check)." }
                },
                "required": ["action", "op"]
            }
        })
    }
}

impl Default for RsiTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for RsiTool {
    fn name(&self) -> &str {
        "rsi"
    }

    fn description(&self) -> &str {
        "Hanzo Recursive Self-Improvement (RSI) & neural-hacking toolkit enforcing HIP-0369 §14 immutable safety boundaries: corpus, probe, edit, quant, memory, harness, eval."
    }

    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }

    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let Some(obj) = params.as_object() else {
            return Ok(ToolResult::ok(envelope_err(
                "rsi",
                "parse",
                "INVALID_ARGS",
                "rsi expects a JSON object payload",
            )));
        };

        let action = obj
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_ascii_lowercase();

        if action.is_empty() {
            return Ok(ToolResult::ok(envelope_err(
                "rsi",
                "parse",
                "INVALID_ARGS",
                format!(
                    "rsi requires action ({})",
                    RSI_PRIMITIVE_TOOLS.join(" | ")
                ),
            )));
        }

        if !is_rsi_tool(&action) {
            return Ok(ToolResult::ok(envelope_err(
                "rsi",
                &action,
                "INVALID_ARGS",
                no_verb("rsi", &action, RSI_PRIMITIVE_TOOLS, RSI_MEANT),
            )));
        }

        let workspace = obj
            .get("workspace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let sandbox_mode = obj
            .get("sandbox_mode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("workspace-write");

        let checkpoint_sha = obj
            .get("checkpoint_sha256")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // Merge optional nested `args` object with top-level primitive parameters (top-level wins).
        let mut primitive_args = Map::new();
        if let Some(nested) = obj.get("args").and_then(Value::as_object) {
            for (k, v) in nested {
                primitive_args.insert(k.clone(), v.clone());
            }
        }
        for (k, v) in obj {
            if matches!(
                k.as_str(),
                "action" | "workspace" | "sandbox_mode" | "checkpoint_sha256" | "args"
            ) {
                continue;
            }
            primitive_args.insert(k.clone(), v.clone());
        }

        let ctx = RsiExecCtx::new(&workspace)
            .with_sandbox_mode(sandbox_mode)
            .with_checkpoint_sha256(checkpoint_sha);

        match execute_rsi_tool(&ctx, &action, &Value::Object(primitive_args)).await {
            Ok(data) => Ok(ToolResult::ok(envelope_ok("rsi", &action, data))),
            Err(e) => {
                let msg = e.to_string();
                let code = if msg.contains("HIP-0369") {
                    "HIP0369_BOUNDARY_REFUSAL"
                } else {
                    "RSI_ERROR"
                };
                Ok(ToolResult::ok(envelope_err("rsi", &action, code, msg)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rsi_eval_mcnemar_and_hip0369_refusal() {
        let tool = RsiTool::new();
        let ok = tool
            .execute(json!({ "action": "eval", "op": "mcnemar", "a": 50, "b": 1, "c": 11, "d": 10 }))
            .await
            .unwrap();
        assert_eq!(ok.content["ok"], true, "{}", ok.content);
        assert!(ok.content["data"]["p_value"].as_f64().unwrap() < 0.01);

        let refused = tool
            .execute(json!({ "action": "eval", "op": "mutate" }))
            .await
            .unwrap();
        assert_eq!(refused.content["ok"], false);
        assert_eq!(refused.content["error"]["code"], "HIP0369_BOUNDARY_REFUSAL");
        assert!(refused.content["error"]["message"]
            .as_str()
            .unwrap()
            .contains("HIP-0369 §14"));
    }

    #[tokio::test]
    async fn rsi_rejects_unknown_primitive_with_no_verb() {
        let tool = RsiTool::new();
        let bad = tool
            .execute(json!({ "action": "decontam", "op": "decontam" }))
            .await
            .unwrap();
        assert_eq!(bad.content["ok"], false);
        assert_eq!(bad.content["error"]["code"], "INVALID_ARGS");
        assert!(bad.content["error"]["message"]
            .as_str()
            .unwrap()
            .contains("use `corpus`"));
    }
}
