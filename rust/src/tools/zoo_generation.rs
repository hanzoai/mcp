//! Generation updates, lease fencing and release audits for the Zoo tool.
use super::{opt_bool, opt_u64, str_param, validate_segment};
use reqwest::Method;
use serde_json::{json, Map, Value};

fn copy_str_fields(params: &Value, body: &mut Map<String, Value>, fields: &[&str]) {
    for field in fields {
        if let Some(s) = str_param(params, &[field]) {
            body.insert((*field).into(), json!(s));
        }
    }
}

fn opt_f64(params: &Value, key: &str) -> std::result::Result<Option<f64>, String> {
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

fn opt_fencing_token(params: &Value) -> std::result::Result<Option<Value>, String> {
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

fn resolve_family_gen(params: &Value) -> std::result::Result<(String, String), String> {
    let fam_raw = str_param(params, &["family", "species"]).unwrap_or("");
    let gen_raw = str_param(params, &["generation", "gen"]).unwrap_or("");
    let fam = validate_segment(fam_raw, "family")?;
    let gen = validate_segment(gen_raw, "generation")?;
    Ok((fam, gen))
}

pub(super) fn build_update_generation(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    if [
        "certified",
        "bf16_gates_passed",
        "quant_gates_passed",
        "gate_total",
        "gate_program",
        "sha256_verified",
        "formats",
        "links",
        "notes",
    ]
    .iter()
    .any(|key| params.get(*key).is_some())
    {
        return Err("Use update_gate with model evidence, or update_model for notes".into());
    }
    for field in [
        "stage",
        "summary",
        "owner",
        "visibility",
        "workstream",
        "docs_markdown",
        "next_milestone",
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

pub(super) fn build_post_update(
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

pub(super) fn build_claim(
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

pub(super) fn build_renew(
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

pub(super) fn build_release(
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

pub(super) fn build_audit(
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

pub(super) fn build_confirm(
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
