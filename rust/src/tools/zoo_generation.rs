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
    let n = v.as_u64().or_else(|| {
        let s = v.as_str()?.trim();
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    });
    match n {
        Some(n) if n > 0 && n < (1u64 << 53) => Ok(Some(json!(n))),
        _ => Err("fencing_token must be a positive safe integer".into()),
    }
}

pub(super) fn audit_digest(params: &Value, key: &str) -> Result<String, String> {
    let raw = str_param(params, &[key])
        .unwrap_or_default()
        .to_ascii_lowercase();
    let digest = raw.strip_prefix("sha256:").unwrap_or(&raw);
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{key} requires a SHA-256 digest"));
    }
    Ok(digest.to_owned())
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
    if let Some(track) = str_param(params, &["track"]) {
        if !body.contains_key("fencing_token") {
            return Err("Updating a generation track requires fencing_token".into());
        }
        body.insert("track".into(), json!(track));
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
        .filter(|k| !matches!(k.as_str(), "org" | "fencing_token" | "holder" | "track"))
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
    } else if opt_bool(params, "force")? != Some(true) {
        return Err("release requires fencing_token".into());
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
    let revision = str_param(params, &["hf_revision"]).unwrap_or_default();
    if !matches!(revision.len(), 40 | 64) || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("hf_revision must identify the exact audited revision".into());
    }
    if str_param(params, &["format"]).is_none() || str_param(params, &["hf_repo"]).is_none() {
        return Err("audit requires format and hf_repo".into());
    }
    let weight_sha256 = audit_digest(params, "weight_sha256")?;
    let mut body = Map::new();
    body.insert("weight_sha256".into(), json!(weight_sha256));
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(
        params,
        &mut body,
        &[
            "artifact_key",
            "format",
            "hf_repo",
            "hf_revision",
            "gate_program",
            "track",
        ],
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
            if !v.is_object() {
                return Err("checks must be an object keyed by audit dimension".into());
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
    let weight_sha256 = audit_digest(params, "weight_sha256")?;
    let evidence_digest = audit_digest(params, "evidence_digest")?;
    let confirmed = params["confirmed"]
        .as_bool()
        .ok_or("confirm requires an explicit confirmed boolean")?;
    let mut body = Map::new();
    body.insert("artifact_key".into(), json!(artifact_key));
    body.insert("weight_sha256".into(), json!(weight_sha256));
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    body.insert("confirmed".into(), json!(confirmed));
    body.insert("evidence_digest".into(), json!(evidence_digest));
    copy_str_fields(params, &mut body, &["note"]);
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/confirm"),
        Some(Value::Object(body)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_track_update_requires_a_precise_fence() {
        let mut update = json!({"family":"zen","generation":"zen7","track":"weight_only","stage":"training","holder":"owner"});
        for invalid in [
            json!(0),
            json!("not numeric"),
            json!(1_u64 << 53),
            Value::Null,
        ] {
            update["fencing_token"] = invalid;
            assert!(build_update_generation(&update, None).is_err());
        }
        update["fencing_token"] = json!("17");
        let (_, _, body) = build_update_generation(&update, None).unwrap();
        let body = body.unwrap();
        assert_eq!(body["track"], "weight_only");
        assert_eq!(body["fencing_token"], 17);
        assert_eq!(body["holder"], "owner");
        update.as_object_mut().unwrap().remove("stage");
        assert!(build_update_generation(&update, None).is_err());
    }

    #[test]
    fn confirm_and_revoke_require_a_reviewed_digest_and_explicit_choice() {
        let mut params = json!({
            "family":"zen","generation":"zen7","artifact_key":"format:repository",
            "weight_sha256":"a".repeat(64),"evidence_digest":"b".repeat(64)
        });
        assert!(build_confirm(&params, None).is_err());
        for confirmed in [true, false] {
            params["confirmed"] = json!(confirmed);
            params["evidence_digest"] = json!("b".repeat(64));
            let (_, _, body) = build_confirm(&params, None).unwrap();
            let body = body.unwrap();
            assert_eq!(body["evidence_digest"], params["evidence_digest"]);
            assert_eq!(body["confirmed"], confirmed);
            for invalid in [Value::Null, json!("main"), json!("a".repeat(63))] {
                params["evidence_digest"] = invalid;
                assert!(build_confirm(&params, None).is_err());
            }
        }
    }
}
