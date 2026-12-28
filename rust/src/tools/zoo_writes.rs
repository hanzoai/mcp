//! Build only the typed fields supported by Zoo. Receipts and server policy
//! determine qualification. A submitted pass is unverified until then.

use super::{str_param, CERTIFIED_FORBIDDEN_MSG, ZOO_GATE_STATUSES};
use serde_json::{json, Map, Value};

fn validate_gate_id(raw: &str) -> Option<String> {
    let up = raw.trim().to_ascii_uppercase();
    let num: u8 = up.strip_prefix('G')?.parse().ok()?;
    if (1..=12).contains(&num) && up == format!("G{num}") {
        Some(up)
    } else {
        None
    }
}

pub(super) fn build_update_model_payload(params: &Value) -> std::result::Result<Value, String> {
    if str_param(params, &["status"])
        .is_some_and(|s| s.eq_ignore_ascii_case("certified") || s.eq_ignore_ascii_case("published"))
    {
        return Err("certification and publication require verified evidence".into());
    }
    if params.get("certified").is_some_and(|v| !v.is_null()) {
        return Err(CERTIFIED_FORBIDDEN_MSG.into());
    }
    let mut body = Map::new();
    for field in [
        "status",
        "owner",
        "eta",
        "active_job_id",
        "hardware_class",
        "notes",
        "summary",
    ] {
        if let Some(v) = params.get(field) {
            if !v.is_null() {
                let s = v
                    .as_str()
                    .ok_or_else(|| format!("{field} must be a string"))?;
                body.insert(field.into(), json!(s));
            }
        }
    }
    if let Some(v) = params.get("blockers") {
        if !v.is_null() {
            let arr = v
                .as_array()
                .ok_or_else(|| "blockers must be an array of strings".to_string())?;
            if !arr.iter().all(Value::is_string) {
                return Err("blockers must be an array of strings".into());
            }
            body.insert("blockers".into(), Value::Array(arr.clone()));
        }
    }
    if body.is_empty() {
        return Err("update_model requires at least one updatable field".into());
    }
    Ok(Value::Object(body))
}

pub(super) fn build_update_gate_payload(params: &Value) -> std::result::Result<Value, String> {
    if params.get("certified").is_some_and(|v| !v.is_null()) {
        return Err(CERTIFIED_FORBIDDEN_MSG.into());
    }
    let format = str_param(params, &["format"])
        .ok_or_else(|| "format required (e.g. bf16, nvfp4, mlx-4bit, gguf-ptq1_0)".to_string())?;
    let gates_arr = params
        .get("gates")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "gates must be a non-empty array of G1..G12 gate results".to_string())?;

    let mut gates = Vec::with_capacity(gates_arr.len());
    for (idx, entry) in gates_arr.iter().enumerate() {
        let obj = entry
            .as_object()
            .ok_or_else(|| format!("gates[{idx}] must be an object"))?;
        if obj.get("certified").is_some_and(|v| !v.is_null()) {
            return Err(CERTIFIED_FORBIDDEN_MSG.into());
        }
        let gate_id = obj
            .get("gate")
            .and_then(Value::as_str)
            .and_then(validate_gate_id)
            .ok_or_else(|| format!("gates[{idx}].gate must be G1..G12"))?;
        let status = obj
            .get("status")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| ZOO_GATE_STATUSES.contains(&s.as_str()))
            .ok_or_else(|| {
                format!(
                    "gates[{idx}].status must be one of: {}",
                    ZOO_GATE_STATUSES.join(", ")
                )
            })?;
        let mut g = Map::new();
        g.insert("gate".into(), json!(gate_id));
        g.insert("status".into(), json!(status));
        if let Some(v) = obj.get("score") {
            if !v.is_null() {
                let sc = v
                    .as_f64()
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| format!("gates[{idx}].score must be a finite number"))?;
                g.insert("score".into(), json!(sc));
            }
        }
        for opt_field in ["receipt_ref", "detail"] {
            if let Some(v) = obj.get(opt_field) {
                if !v.is_null() {
                    let s = v
                        .as_str()
                        .ok_or_else(|| format!("gates[{idx}].{opt_field} must be a string"))?
                        .trim();
                    if !s.is_empty() {
                        g.insert(opt_field.into(), json!(s));
                    }
                }
            }
        }
        gates.push(Value::Object(g));
    }

    let mut body = Map::new();
    body.insert("format".into(), json!(format));
    body.insert("gates".into(), Value::Array(gates));
    for field in [
        "label",
        "role",
        "gate_binary",
        "checkpoint_sha256",
        "hardware_class",
        "hf_repo",
        "artifact_revision",
        "config_sha256",
        "tokenizer_sha256",
        "runtime_sha256",
        "parent_checkpoint_sha256",
        "gate_version",
    ] {
        if let Some(v) = params.get(field) {
            if !v.is_null() {
                let s = v
                    .as_str()
                    .ok_or_else(|| format!("{field} must be a string"))?
                    .trim();
                if !s.is_empty() {
                    body.insert(field.into(), json!(s));
                }
            }
        }
    }
    if let Some(v) = params.get("note").or_else(|| params.get("notes")) {
        if !v.is_null() {
            let s = v
                .as_str()
                .ok_or_else(|| "note must be a string".to_string())?
                .trim();
            if !s.is_empty() {
                body.insert("note".into(), json!(s));
            }
        }
    }
    Ok(Value::Object(body))
}
