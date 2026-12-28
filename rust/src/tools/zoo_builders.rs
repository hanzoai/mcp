//! Validation helpers and write payload builders for the canonical `zoo` MCP tool.

use reqwest::Method;
use serde_json::{json, Map, Value};

use super::zoo_schema::{ZOO_DESCENDANT_RELATIONS, ZOO_GATE_STATUSES};

const CERTIFIED_FORBIDDEN_MSG: &str = "certified cannot be set directly; certification is strictly derived server-side from G1..G12 receipts";

pub(crate) fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn validate_segment(raw: &str, field: &str) -> std::result::Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(format!("{field} required"));
    }
    if s.len() > 256
        || s.contains('/')
        || s.contains('\\')
        || s.contains('?')
        || s.contains('#')
        || s.contains("..")
        || s.chars().any(char::is_whitespace)
    {
        return Err(format!("invalid {field} {raw:?}"));
    }
    Ok(encode_segment(s))
}

pub(crate) fn validate_org(raw: &str) -> std::result::Result<String, String> {
    let org = raw.trim();
    if org.is_empty() {
        return Err("org cannot be empty".into());
    }
    if org.len() > 128
        || !org
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return Err(format!(
            "invalid org slug {raw:?}: use letters, digits, '.', '_', or '-'"
        ));
    }
    Ok(org.to_string())
}

pub(crate) fn validate_descendant_relation(
    params: &Value,
) -> std::result::Result<Option<String>, String> {
    let Some(v) = params.get("relation") else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or_else(|| {
        format!(
            "relation must be one of: {}",
            ZOO_DESCENDANT_RELATIONS.join(", ")
        )
    })?;
    let trimmed = s.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !ZOO_DESCENDANT_RELATIONS.contains(&trimmed.as_str()) {
        return Err(format!(
            "relation must be one of: {}",
            ZOO_DESCENDANT_RELATIONS.join(", ")
        ));
    }
    Ok(Some(trimmed))
}

fn validate_gate_id(raw: &str) -> Option<String> {
    let up = raw.trim().to_ascii_uppercase();
    let num: u8 = up.strip_prefix('G')?.parse().ok()?;
    if (1..=12).contains(&num) && up == format!("G{num}") {
        Some(up)
    } else {
        None
    }
}

pub(crate) fn str_param<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = params
            .get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

pub(crate) fn copy_str_fields(params: &Value, body: &mut Map<String, Value>, fields: &[&str]) {
    for field in fields {
        if let Some(s) = str_param(params, &[field]) {
            body.insert((*field).into(), json!(s));
        }
    }
}

pub(crate) fn opt_bool(params: &Value, key: &str) -> std::result::Result<Option<bool>, String> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(b) = v.as_bool() {
        return Ok(Some(b));
    }
    if let Some(s) = v.as_str() {
        match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => return Ok(Some(true)),
            "false" | "0" => return Ok(Some(false)),
            _ => {}
        }
    }
    Err(format!("{key} must be a boolean"))
}

pub(crate) fn opt_u64(params: &Value, key: &str) -> std::result::Result<Option<u64>, String> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_u64() {
        return Ok(Some(n));
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return Ok(None);
        }
        if let Ok(n) = t.parse::<u64>() {
            return Ok(Some(n));
        }
    }
    Err(format!("{key} must be a non-negative integer"))
}

pub(crate) fn opt_f64(params: &Value, key: &str) -> std::result::Result<Option<f64>, String> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_f64() {
        if n.is_finite() && n >= 0.0 {
            return Ok(Some(n));
        }
    } else if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return Ok(None);
        }
        if let Ok(n) = t.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Ok(Some(n));
            }
        }
    }
    Err(format!("{key} must be a non-negative number"))
}

pub(crate) fn opt_fencing_token(params: &Value) -> std::result::Result<Option<Value>, String> {
    let Some(v) = params.get("fencing_token") else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_u64() {
        return Ok(Some(json!(n)));
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return Ok(None);
        }
        return Ok(Some(json!(t)));
    }
    Err("fencing_token must be a non-negative integer or non-empty string".into())
}

pub(crate) fn resolve_family_gen(params: &Value) -> std::result::Result<(String, String), String> {
    let fam_raw = str_param(params, &["family", "species"]).unwrap_or("");
    let gen_raw = str_param(params, &["generation", "gen"]).unwrap_or("");
    let fam = validate_segment(fam_raw, "family")?;
    let gen = validate_segment(gen_raw, "generation")?;
    Ok((fam, gen))
}

pub(crate) fn build_update_generation(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    for field in [
        "stage",
        "summary",
        "owner",
        "visibility",
        "gate_program",
        "notes",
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
    if let Some(v) = params.get("holder") {
        if !v.is_null() {
            let s = v
                .as_str()
                .ok_or_else(|| "holder must be a string".to_string())?
                .trim();
            if !s.is_empty() {
                body.insert("holder".into(), json!(s));
            }
        }
    }
    if let Some(tok) = opt_fencing_token(params)? {
        body.insert("fencing_token".into(), tok);
    }
    for field in ["bf16_gates_passed", "quant_gates_passed", "gate_total"] {
        if let Some(n) = opt_u64(params, field)? {
            body.insert(field.into(), json!(n));
        }
    }
    if let Some(b) = opt_bool(params, "sha256_verified")? {
        body.insert("sha256_verified".into(), json!(b));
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
    if let Some(v) = params.get("formats") {
        if !v.is_null() {
            if !v.is_array() && !v.is_object() {
                return Err("formats must be an array or object".into());
            }
            body.insert("formats".into(), v.clone());
        }
    }
    if let Some(v) = params.get("links") {
        if !v.is_null() {
            if !v.is_object() {
                return Err("links must be an object".into());
            }
            body.insert("links".into(), v.clone());
        }
    }
    let update_keys = body
        .keys()
        .filter(|k| !matches!(k.as_str(), "org" | "fencing_token" | "holder"))
        .count();
    if update_keys == 0 {
        return Err("update_generation requires at least one updatable field".into());
    }
    Ok((
        Method::PUT,
        format!("/v1/zoo/families/{fam}/generations/{gen}"),
        Some(Value::Object(body)),
    ))
}

pub(crate) fn build_post_update(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(
        params,
        &mut body,
        &[
            "kind",
            "title",
            "body",
            "commit_sha",
            "receipt_url",
            "visibility",
        ],
    );
    if let Some(v) = params.get("metrics") {
        if !v.is_null() {
            if !v.is_object() {
                return Err("metrics must be an object".into());
            }
            body.insert("metrics".into(), v.clone());
        }
    }
    if !body.contains_key("title") && !body.contains_key("body") {
        return Err("post_update requires title or body".into());
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/updates"),
        Some(Value::Object(body)),
    ))
}

pub(crate) fn build_claim(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(
        params,
        &mut body,
        &["holder", "work", "node", "job_id", "track"],
    );
    if let Some(ttl) = opt_u64(params, "ttl_seconds")? {
        body.insert("ttl_seconds".into(), json!(ttl));
    }
    if let Some(force) = opt_bool(params, "force")? {
        body.insert("force".into(), json!(force));
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/claim"),
        Some(Value::Object(body)),
    ))
}

pub(crate) fn build_renew(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let tok =
        opt_fencing_token(params)?.ok_or_else(|| "renew requires fencing_token".to_string())?;
    let mut body = Map::new();
    body.insert("fencing_token".into(), tok);
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(params, &mut body, &["holder", "work", "job_id", "track"]);
    if let Some(ttl) = opt_u64(params, "ttl_seconds")? {
        body.insert("ttl_seconds".into(), json!(ttl));
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/renew"),
        Some(Value::Object(body)),
    ))
}

pub(crate) fn build_release(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(params, &mut body, &["holder", "track"]);
    if let Some(tok) = opt_fencing_token(params)? {
        body.insert("fencing_token".into(), tok);
    }
    if let Some(force) = opt_bool(params, "force")? {
        body.insert("force".into(), json!(force));
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/release"),
        Some(Value::Object(body)),
    ))
}

pub(crate) fn build_audit(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let artifact_key =
        str_param(params, &["artifact_key"]).ok_or_else(|| "artifact_key required".to_string())?;
    let weight_sha256 = str_param(params, &["weight_sha256"])
        .ok_or_else(|| "weight_sha256 required".to_string())?;
    let mut body = Map::new();
    body.insert("artifact_key".into(), json!(artifact_key));
    body.insert("weight_sha256".into(), json!(weight_sha256));
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(
        params,
        &mut body,
        &["format", "hf_repo", "hf_revision", "gate_program", "track"],
    );
    if let Some(b) = opt_bool(params, "hf_sha256_match")? {
        body.insert("hf_sha256_match".into(), json!(b));
    }
    for field in ["gates_passed", "gates_total"] {
        if let Some(n) = opt_u64(params, field)? {
            body.insert(field.into(), json!(n));
        }
    }
    for field in ["decode_tok_s", "ttft_ms", "peak_vram_gib"] {
        if let Some(n) = opt_f64(params, field)? {
            body.insert(field.into(), json!(n));
        }
    }
    if let Some(v) = params.get("checks") {
        if !v.is_null() {
            if !v.is_array() && !v.is_object() {
                return Err("checks must be an array or object".into());
            }
            body.insert("checks".into(), v.clone());
        }
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/audits"),
        Some(Value::Object(body)),
    ))
}

pub(crate) fn build_confirm(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let artifact_key =
        str_param(params, &["artifact_key"]).ok_or_else(|| "artifact_key required".to_string())?;
    let weight_sha256 = str_param(params, &["weight_sha256"])
        .ok_or_else(|| "weight_sha256 required".to_string())?;
    let mut body = Map::new();
    body.insert("artifact_key".into(), json!(artifact_key));
    body.insert("weight_sha256".into(), json!(weight_sha256));
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    if let Some(b) = opt_bool(params, "confirmed")? {
        body.insert("confirmed".into(), json!(b));
    }
    copy_str_fields(params, &mut body, &["note"]);
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/confirm"),
        Some(Value::Object(body)),
    ))
}

pub(crate) fn build_update_model_payload(params: &Value) -> std::result::Result<Value, String> {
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

pub(crate) fn build_update_gate_payload(params: &Value) -> std::result::Result<Value, String> {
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
