//! IAM-scoped report writes. A session declaration is distinct from a signed device claim.
use super::{encode_segment, generation::audit_digest, research::is_generation};
use regex::Regex;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::{collections::HashSet, sync::LazyLock};

type Request = (Method, String, Option<Value>);

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "agent_heartbeat" | "agent_delete" | "review" | "publish" | "retract"
    )
}

static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN |\b(?:(?:sk-|hk-)[A-Za-z0-9_-]{8,}|gh[po]_[A-Za-z0-9]{12,}|xox[baprs]-[A-Za-z0-9-]{10,}|Bearer\s+[A-Za-z0-9._-]{16,})\b").expect("token pattern")
});

fn text<'a>(value: &'a Value, key: &str, max: usize, public: bool) -> Result<&'a str, String> {
    value
        .as_str()
        .filter(|s| {
            (!s.is_empty() || key == "published_summary")
                && s.len() <= max
                && s.trim() == *s
                && !s.chars().any(char::is_control)
                && !SENSITIVE.is_match(s)
                && (!public || (!s.contains(['<', '>', '@']) && !s.contains("://")))
        })
        .ok_or_else(|| format!("Invalid {key}"))
}

fn claim_id(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .ok_or_else(|| "Invalid claim ID".into())
}

fn claims(value: &Value) -> Result<Value, String> {
    let input = value
        .as_array()
        .filter(|v| v.len() <= 32)
        .ok_or("Expected at most 32 claims")?;
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(input.len());
    for c in input {
        if c.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "id" | "label" | "track" | "receipt_ref" | "value" | "methodology"
                )
            })
        }) {
            return Err("Invalid claim fields".into());
        }
        let label = text(&c["label"], "label", 128, true)?;
        let track = text(&c["track"], "track", 64, true)?;
        if !label.contains(" / ")
            || !matches!(
                track,
                "weight_only" | "architecture" | "efficiency" | "safety"
            )
        {
            return Err("Invalid claim label or track".into());
        }
        let receipt = audit_digest(c, "receipt_ref")?;
        let measurement = text(&c["value"], "value", 64, true)?;
        if !serde_json::from_str::<f64>(measurement).is_ok_and(f64::is_finite) {
            return Err("Expected a finite decimal measurement".into());
        }
        if !seen.insert((track, label, receipt.clone())) {
            return Err("Duplicate claim".into());
        }
        let mut row = json!({
            "label": label, "track": track, "receipt_ref": receipt,
            "value": measurement,
            "methodology": text(&c["methodology"],"methodology",480,true)?
        });
        if let Some(id) = c.get("id") {
            row["id"] = json!(claim_id(id)?);
        }
        out.push(row);
    }
    Ok(Value::Array(out))
}

const LABELS: &[&str] = &[
    "session_name",
    "agent_llm",
    "machine_id",
    "hardware_class",
    "target_model",
    "study_id",
    "job_id",
    "last_metric",
    "eta",
];
const STEPS: &[&str] = &["step_current", "step_total", "ttl_seconds"];
const ENUMS: &[(&str, &[&str])] = &[
    (
        "agent_harness",
        &["antigravity", "claude", "codex", "hanzo-agent", "custom"],
    ),
    ("gpu_backend", &["metal", "cuda", "rocm", "vulkan", "cpu"]),
    (
        "phase",
        &[
            "train", "distill", "quantize", "gate", "bench", "audit", "eval", "idle", "blocked",
        ],
    ),
    ("status", &["active", "completed", "failed"]),
];

fn permitted(action: &str, k: &str) -> bool {
    if matches!(k, "action" | "org" | "include_private") {
        return true;
    }
    match action {
        "agent_heartbeat" => {
            matches!(k, "agent_id" | "declared_autonomous")
                || LABELS.contains(&k)
                || STEPS.contains(&k)
                || ENUMS.iter().any(|(key, _)| *key == k)
        }
        "agent_delete" => k == "agent_id",
        "review" => matches!(k, "id" | "decision" | "subject_digest" | "message"),
        "publish" => matches!(
            k,
            "id" | "subject_digest"
                | "published_summary"
                | "publish_gate_receipts"
                | "published_claims"
        ),
        "retract" => matches!(k, "id" | "claim_id"),
        _ => false,
    }
}

fn declaration(args: &Value, agent: &str, org: Option<&str>) -> Result<Value, String> {
    let mut body = Map::new();
    body.insert("agent_id".into(), json!(agent));
    if let Some(v) = args.get("declared_autonomous") {
        let flag = v.as_bool().ok_or("declared_autonomous must be a boolean")?;
        body.insert("declared_autonomous".into(), Value::Bool(flag));
    }
    if let Some(org) = org {
        body.insert("org".into(), json!(org));
    }
    for &k in LABELS {
        if let Some(value) = args.get(k) {
            body.insert(k.to_owned(), json!(text(value, k, 256, false)?));
        }
    }
    for &(k, choices) in ENUMS {
        if let Some(value) = args.get(k) {
            let val = text(value, k, 256, false)?;
            if !choices.contains(&val) {
                return Err(format!("Invalid {k}"));
            }
            body.insert(k.to_owned(), json!(val));
        }
    }
    if !body.contains_key("phase") && !body.contains_key("target_model") {
        return Err("A target_model or phase is required".into());
    }
    for &k in STEPS {
        if let Some(value) = args.get(k) {
            let n = value
                .as_u64()
                .filter(|n| *n < 1 << 53 && (k != "ttl_seconds" || *n <= 3600))
                .ok_or_else(|| format!("Invalid {k}"))?;
            body.insert(k.to_owned(), json!(n));
        }
    }
    let total = args["step_total"].as_u64().unwrap_or(0);
    if total > 0 && args["step_current"].as_u64().is_some_and(|n| n > total) {
        return Err("Invalid step range".into());
    }
    Ok(Value::Object(body))
}

pub(super) fn request(
    action: &str,
    args: &Value,
    org: Option<&str>,
    query: &mut Vec<(&'static str, String)>,
) -> Result<Request, String> {
    if !handles(action)
        || args
            .as_object()
            .is_none_or(|o| o.keys().any(|k| !permitted(action, k)))
    {
        return Err(format!("Unexpected field for {action}"));
    }
    if args
        .get("org")
        .is_some_and(|v| org.is_none() || v.as_str() != org)
        || args.get("include_private").is_some_and(|v| v != true)
    {
        return Err("Select a valid private IAM scope".into());
    }
    if action == "agent_heartbeat" || action == "agent_delete" {
        let agent = text(&args["agent_id"], "agent_id", 128, false)?;
        if !agent.as_bytes()[0].is_ascii_alphanumeric()
            || !agent
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
        {
            return Err("Invalid agent_id".into());
        }
        if action == "agent_delete" {
            if let Some(org) = org {
                query.push(("org", org.to_owned()));
            }
            let path = format!("/v1/zoo/agents/{}", encode_segment(agent));
            return Ok((Method::DELETE, path, None));
        }
        let body = declaration(args, agent, org)?;
        return Ok((Method::POST, "/v1/zoo/agents/heartbeat".into(), Some(body)));
    }
    if args["include_private"] != true {
        return Err("Release decisions require include_private=true".into());
    }
    let id = text(&args["id"], "id", 256, false)?;
    if !id.as_bytes()[0].is_ascii_alphanumeric()
        || id.contains("..")
        || is_generation(id)
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err("An exact model ID is required".into());
    }
    let path = format!("/v1/zoo/models/{id}/publish");
    if action == "retract" {
        let claim = if args["claim_id"] == "all" {
            "all"
        } else {
            claim_id(&args["claim_id"])?
        };
        return Ok((Method::DELETE, format!("{path}/{claim}"), None));
    }
    let mut body = json!({"subject_digest":audit_digest(args,"subject_digest")?});
    if action == "review" {
        if !matches!(args["decision"].as_str(), Some("approve" | "revoke")) {
            return Err("Select approve or revoke".into());
        }
        body["action"] = args["decision"].clone();
        body["subject_id"] = json!(id);
        if let Some(v) = args.get("message") {
            body["message"] = json!(text(v, "message", 4096, false)?);
        }
        return Ok((Method::POST, "/v1/zoo/updates".into(), Some(body)));
    }
    if let Some(v) = args.get("published_summary") {
        body["published_summary"] = json!(text(v, "published_summary", 640, true)?);
    }
    if let Some(v) = args.get("publish_gate_receipts") {
        body["publish_gate_receipts"] =
            json!(v.as_bool().ok_or("publish_gate_receipts must be boolean")?);
    }
    if let Some(v) = args.get("published_claims") {
        body["published_claims"] = claims(v)?;
    }
    if body.as_object().is_none_or(|o| o.len() == 1) {
        return Err("Explicit editorial decision required".into());
    }
    Ok((Method::POST, path, Some(body)))
}

fn present(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.trim().is_empty())
}

pub(super) fn valid_agent(row: &Value) -> bool {
    row["source"] == "declared"
        && row.get("autonomous").is_none()
        && row.get("verified").is_none()
        && row.get("declared_autonomous").is_none_or(Value::is_boolean)
        && present(&row["agent_id"])
        && present(&row["last_heartbeat_at"])
        && present(&row["updated_at"])
        && present(&row["status"])
}

pub(super) struct Release<'a> {
    pub(super) id: String,
    digest: &'a str,
    pub(super) approved: bool,
}

fn exact_audit(path: &str, body: &Value, row: &Value) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    let same = |name: &str, i: usize| {
        row[name]
            .as_str()
            .zip(parts.get(i))
            .is_some_and(|(v, p)| !v.is_empty() && encode_segment(v).eq_ignore_ascii_case(p))
    };
    if row["visibility"] != "private"
        || !same("family", 4)
        || !same("generation", 6)
        || claim_id(&body["weight_sha256"]).is_err()
        || row["weight_sha256"] != body["weight_sha256"]
        || !row["hf_revision"]
            .as_str()
            .is_some_and(|r| matches!(r.len(), 40 | 64) && r.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return false;
    }
    let key = &row["artifact_key"];
    if !present(key)
        || body
            .get("artifact_key")
            .is_some_and(|s| !s.as_str().is_some_and(|s| s.to_ascii_lowercase() == *key))
    {
        return false;
    }
    if !path.ends_with("/audits") {
        return present(&body["artifact_key"]);
    }
    let (Some(format), Some(repo)) = (body["format"].as_str(), body["hf_repo"].as_str()) else {
        return false;
    };
    let slug = format
        .to_ascii_lowercase()
        .replace(' ', "-")
        .replace("gguf-ptq1_0", "ptq1_0");
    row["hf_repo"] == repo && *key == format!("{slug}:{}", repo.to_ascii_lowercase())
}

// A reviewer pins both digests. Resolve the immutable artifact revision from
// that single private report before either confirming or revoking it.
pub(super) fn reviewed_artifact(path: &str, body: &Value, detail: &Value) -> Option<String> {
    let key = body["artifact_key"].as_str()?;
    let confirm = body["confirmed"].as_bool()?;
    let mut rows = detail["audits"].as_array()?.iter().filter(|r| {
        r["artifact_key"]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case(key))
    });
    let a = rows.next()?;
    if rows.next().is_some()
        || detail.get("error").is_some()
        || detail.get("operations").is_some()
        || detail["visibility"] != "private_included"
        || !exact_audit(path, body, a)
        || !detail["family"]
            .as_str()?
            .eq_ignore_ascii_case(a["family"].as_str()?)
        || !detail["generation"]["id"]
            .as_str()?
            .eq_ignore_ascii_case(a["generation"].as_str()?)
        || claim_id(&body["evidence_digest"]).is_err()
        || a["evidence_digest"] != body["evidence_digest"]
        || a["confirmed"] != !confirm
        || a["status"] != if confirm { "ready" } else { "confirmed" }
        || !confirm && a["confirmed_sha256"] != body["weight_sha256"]
    {
        return None;
    }
    Some(a["hf_revision"].as_str()?.to_owned())
}

pub(super) fn valid_audit(path: &str, body: &Value, revision: Option<&str>, row: &Value) -> bool {
    let a = &row["audit"];
    if row.get("error").is_some()
        || row.get("operations").is_some()
        || row["visibility"] != "private_included"
        || !exact_audit(path, body, a)
    {
        return false;
    }
    if path.ends_with("/audits") {
        return a["confirmed"] == false && a["hf_revision"] == body["hf_revision"];
    }
    if !revision.is_some_and(|r| a["hf_revision"] == r)
        || claim_id(&body["evidence_digest"]).is_err()
        || a["evidence_digest"] != body["evidence_digest"]
        || a["confirmed"] != body["confirmed"]
    {
        return false;
    }
    match body["confirmed"].as_bool() {
        Some(true) => {
            a["status"] == "confirmed"
                && a["confirmed_sha256"] == body["weight_sha256"]
                && present(&a["confirmed_by"])
        }
        Some(false) => a["status"] == "ready" && a.get("confirmed_sha256").is_none_or(|s| s == ""),
        None => false,
    }
}

// Approving a paired release creates the grant. Publishing needs an existing
// grant. Revocations must still work after a qualification has lapsed.
pub(super) fn release<'a>(
    action: &str,
    path: &str,
    body: Option<&'a Value>,
) -> Result<Option<Release<'a>>, String> {
    if !matches!(action, "publish" | "review") {
        return Ok(None);
    }
    let body = body.ok_or("Missing release decision")?;
    if action == "review" && body["action"] == "revoke" {
        return Ok(None);
    }
    let id = if action == "review" {
        body["subject_id"].as_str()
    } else {
        path.split('/').nth(4)
    }
    .filter(|v| !v.is_empty())
    .ok_or("Missing release model")?;
    Ok(Some(Release {
        id: id.to_ascii_lowercase(),
        digest: claim_id(&body["subject_digest"])?,
        approved: action == "publish",
    }))
}

impl Release<'_> {
    pub(super) fn matches(&self, row: &Value, approved: bool) -> bool {
        let model = &row["model"];
        let gates = &model["gates_summary"];
        row.get("error").is_none()
            && row.get("operations").is_none()
            && row["visibility"] == "private_included"
            && model["id"] == self.id
            && gates["paired_certified"] == true
            && gates["subject_digest"] == self.digest
            && (!approved || (model["certified"] == true && gates["publication_allowed"] == true))
    }
}

fn saved_claims(publication: &Value) -> Option<&[Value]> {
    let rows = match publication.get("published_claims") {
        None => &[][..],
        Some(value) => value.as_array()?.as_slice(),
    };
    if rows.len() > 32 {
        return None;
    }
    let mut seen = HashSet::new();
    for c in rows {
        if !seen.insert(claim_id(&c["id"]).ok()?) {
            return None;
        }
    }
    Some(rows)
}

fn publication_matches(publication: &Value, body: &Value) -> bool {
    let Some(saved) = saved_claims(publication) else {
        return false;
    };
    if publication["subject_digest"] != body["subject_digest"]
        || body.get("published_summary").is_some_and(|s| {
            match publication.get("published_summary") {
                Some(value) => s != value,
                None => s != "",
            }
        })
        || body
            .get("publish_gate_receipts")
            .is_some_and(|b| *b != publication["publish_gate_receipts"])
    {
        return false;
    }
    let Some(requested) = body.get("published_claims") else {
        return true;
    };
    requested.as_array().is_some_and(|wanted| {
        wanted.len() == saved.len()
            && wanted.iter().zip(saved).all(|(req, claim)| {
                req.get("id").is_none_or(|id| *id == claim["id"])
                    && ["label", "value", "track", "methodology", "receipt_ref"]
                        .iter()
                        .all(|&key| req[key] == claim[key])
            })
    })
}

pub(super) fn valid_result(action: &str, path: &str, body: Option<&Value>, row: &Value) -> bool {
    if !row.is_object() || row.get("error").is_some() || row.get("operations").is_some() {
        return false;
    }
    if action == "agent_delete" {
        return row["deleted"] == true
            && row["status"] == "completed"
            && row["agent_id"].as_str().is_some_and(|agent| {
                !agent.is_empty() && path == format!("/v1/zoo/agents/{}", encode_segment(agent))
            });
    }
    if action == "review" {
        return row["kind"] == "review"
            && row["visibility"] == "private"
            && present(&row["id"])
            && present(&row["created_at"])
            && body.is_some_and(|b| {
                b["subject_id"]
                    .as_str()
                    .is_some_and(|id| row["model_slug"] == id.to_ascii_lowercase())
                    && row["receipt_ref"] == b["subject_digest"]
                    && row["title"]
                        == format!(
                            "Release review · {}",
                            b["action"].as_str().unwrap_or_default()
                        )
                    && row["message"] == b["message"].as_str().unwrap_or_default()
            });
    }
    if row["visibility"] != "private_included" {
        return false;
    }
    if action == "agent_heartbeat" {
        let agent = &row["agent"];
        return valid_agent(agent)
            && body.is_some_and(|b| {
                agent["agent_id"] == b["agent_id"]
                    && agent.get("declared_autonomous") == b.get("declared_autonomous")
                    && agent["status"] == b["status"].as_str().unwrap_or("active")
            });
    }
    let model = &row["model"];
    if !model["id"].as_str().is_some_and(|id| {
        !id.is_empty()
            && path
                .split('/')
                .nth(4)
                .is_some_and(|s| s.to_ascii_lowercase() == id)
    }) {
        return false;
    }
    let publication = model.get("publication");
    match action {
        "publish" => {
            release(action, path, body)
                .is_ok_and(|parsed| parsed.is_some_and(|r| r.matches(row, true)))
                && body
                    .zip(publication)
                    .is_some_and(|(b, p)| publication_matches(p, b))
        }
        "retract" => match path.split('/').nth(6) {
            Some("all") => publication.is_none(),
            Some(id) => publication.is_some_and(|p| {
                present(&p["updated_at"])
                    && p.get("subject_digest").is_none_or(|d| d == "")
                    && saved_claims(p).is_some_and(|rows| rows.iter().all(|c| c["id"] != id))
            }),
            None => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_decisions_pin_private_evidence_and_artifact_revision() {
        let path = "/v1/zoo/families/zen/generations/zen7/confirm";
        let sha = "a".repeat(64);
        let revision = "c".repeat(40);
        let confirm = json!({"artifact_key":"bf16:zenlm/zen7","weight_sha256":sha,
            "evidence_digest":"b".repeat(64),"confirmed":true});
        let mut revoke = confirm.clone();
        revoke["confirmed"] = json!(false);
        let ready = json!({"family":"zen","generation":"zen7","artifact_key":confirm["artifact_key"],
            "visibility":"private","confirmed":false,"format":"BF16","hf_repo":"zenlm/zen7",
            "weight_sha256":sha,"evidence_digest":confirm["evidence_digest"],"hf_revision":revision,
            "status":"ready"});
        let mut approved = ready.clone();
        approved["confirmed"] = json!(true);
        approved["status"] = json!("confirmed");
        approved["confirmed_by"] = json!("reviewer");
        approved["confirmed_sha256"] = json!(sha);
        let detail = |audits: Value| {
            json!({"family":"zen","generation":{"id":"zen7"},
            "visibility":"private_included","audits":audits})
        };
        assert_eq!(
            reviewed_artifact(path, &confirm, &detail(json!([ready]))),
            Some(revision.clone())
        );
        assert_eq!(
            reviewed_artifact(path, &revoke, &detail(json!([approved]))),
            Some(revision.clone())
        );
        assert!(reviewed_artifact(path, &confirm, &detail(json!([ready, ready]))).is_none());
        for (key, v) in [
            ("status", json!("pending")),
            ("confirmed", json!(true)),
            ("artifact_key", json!("other")),
            ("hf_revision", json!("main")),
            ("family", json!("other")),
            ("weight_sha256", json!("d".repeat(64))),
            ("evidence_digest", json!("e".repeat(64))),
        ] {
            let mut bad = ready.clone();
            bad[key] = v;
            assert!(reviewed_artifact(path, &confirm, &detail(json!([bad]))).is_none());
        }
        let result = |audit: &Value| json!({"visibility":"private_included","audit":audit});
        assert!(valid_audit(
            path,
            &confirm,
            Some(&revision),
            &result(&approved)
        ));
        assert!(valid_audit(path, &revoke, Some(&revision), &result(&ready)));
        assert!(!valid_audit(
            path,
            &revoke,
            Some(&revision),
            &result(&approved)
        ));
        for (key, v) in [
            ("confirmed_by", json!("")),
            ("hf_revision", json!("e".repeat(40))),
            ("confirmed_sha256", json!("d".repeat(64))),
            ("generation", json!("zen6")),
            ("evidence_digest", json!("f".repeat(64))),
            ("status", json!("ready")),
        ] {
            let mut bad = approved.clone();
            bad[key] = v;
            assert!(!valid_audit(path, &confirm, Some(&revision), &result(&bad)));
        }
        let report = json!({"format":"BF16","hf_repo":"zenlm/zen7","hf_revision":revision,"weight_sha256":sha});
        let audits = path.replace("/confirm", "/audits");
        assert!(valid_audit(&audits, &report, None, &result(&ready)));
        assert!(!valid_audit(&audits, &report, None, &result(&approved)));
    }

    #[test]
    fn publication_binds_private_grant_and_exact_editorial_choice() {
        let digest = "a".repeat(64);
        let claim = json!({"id":"b".repeat(64),"track":"efficiency","label":"speed / latency_ms",
            "value":"0","methodology":"elapsed time","receipt_ref":"c".repeat(64)});
        let args = json!({"id":"zen7-35b-a3b","include_private":true,"subject_digest":digest,
            "publish_gate_receipts":false,"published_summary":"","published_claims":[claim]});
        let (_, path, body) = request("publish", &args, None, &mut vec![]).unwrap();
        let subject = release("publish", &path, body.as_ref()).unwrap().unwrap();
        let detail = json!({"visibility":"private_included","model":{"id":args["id"],"certified":true,
            "gates_summary":{"paired_certified":true,"publication_allowed":true,"subject_digest":digest},
            "publication":{"subject_digest":digest,"publish_gate_receipts":false,"published_claims":[claim]}}});
        let acknowledged = |row: &Value| valid_result("publish", &path, body.as_ref(), row);
        assert!(subject.matches(&detail, subject.approved));
        assert!(acknowledged(&detail));
        for (pointer, value) in [
            ("/visibility", json!("public")),
            ("/model/id", json!("other")),
            ("/model/certified", json!(false)),
            ("/model/gates_summary/paired_certified", json!(false)),
            ("/model/gates_summary/publication_allowed", json!(false)),
            ("/model/gates_summary/subject_digest", json!("e".repeat(64))),
        ] {
            let mut bad = detail.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            assert!(!subject.matches(&bad, subject.approved));
            assert!(!acknowledged(&bad));
        }
        for (key, value) in [
            ("subject_digest", json!("d".repeat(64))),
            ("publish_gate_receipts", json!(true)),
            ("published_summary", json!("stale")),
            ("published_claims", json!([])),
            ("published_claims", json!([claim, claim])),
        ] {
            let mut bad = detail.clone();
            bad["model"]["publication"][key] = value;
            assert!(!acknowledged(&bad));
        }
        for (key, value) in [
            ("id", "d".repeat(64)),
            ("value", "1".to_string()),
            ("receipt_ref", "f".repeat(64)),
        ] {
            let mut bad = detail.clone();
            bad["model"]["publication"]["published_claims"][0][key] = json!(value);
            assert!(!acknowledged(&bad));
        }
    }

    #[test]
    fn approval_creates_grant_but_revocation_survives_lapsed_certification() {
        let digest = "a".repeat(64);
        let id = "zen7-35b-a3b";
        let args =
            json!({"id":id,"include_private":true,"decision":"approve","subject_digest":digest});
        let (_, path, approve) = request("review", &args, None, &mut vec![]).unwrap();
        let subject = release("review", &path, approve.as_ref()).unwrap().unwrap();
        let mut detail = json!({"visibility":"private_included","model":{"id":id,"certified":false,
            "gates_summary":{"paired_certified":true,"publication_allowed":false,"subject_digest":digest}}});
        assert!(subject.matches(&detail, subject.approved));
        assert!(!subject.matches(&detail, true));
        detail["model"]["gates_summary"]["subject_digest"] = json!("b".repeat(64));
        assert!(!subject.matches(&detail, subject.approved));

        let revoke = json!({"action":"revoke","subject_id":id,"subject_digest":digest});
        assert!(release("review", &path, Some(&revoke)).unwrap().is_none());
        let mut review = json!({"id":"decision","kind":"review","visibility":"private",
            "title":"Release review · revoke","message":"","receipt_ref":digest,
            "model_slug":id,"created_at":"2026-12-27T01:00:00Z"});
        assert!(valid_result("review", &path, Some(&revoke), &review));
        assert!(!valid_result("review", &path, approve.as_ref(), &review));
        review["message"] = json!("changed");
        assert!(!valid_result("review", &path, Some(&revoke), &review));

        let claim = "f".repeat(64);
        let path = format!("/v1/zoo/models/{id}/publish/{claim}");
        assert!(release("retract", &path, None).unwrap().is_none());
        detail["model"]["publication"] =
            json!({"updated_at":review["created_at"],"published_claims":[]});
        assert!(valid_result("retract", &path, None, &detail));
        detail["model"]["publication"]["published_claims"] = json!([{"id":claim}]);
        assert!(!valid_result("retract", &path, None, &detail));
    }

    #[test]
    fn declarations_do_not_grant_execution_authority() {
        let mut input = json!({"agent_id":"lab:research","agent_harness":"codex","agent_llm":"controller","target_model":"target","step_current":0,"step_total":2,"phase":"eval"});
        let (method, path, body) =
            request("agent_heartbeat", &input, Some("lab"), &mut vec![]).unwrap();
        assert_eq!(
            (method, path.as_str()),
            (Method::POST, "/v1/zoo/agents/heartbeat")
        );
        let body = body.unwrap();
        assert_eq!(body["org"], "lab");
        assert_eq!(body["step_current"], 0);
        assert!(body.get("declared_autonomous").is_none());
        for declared in [false, true] {
            let mut report = input.clone();
            report["declared_autonomous"] = json!(declared);
            let (_, path, body) = request("agent_heartbeat", &report, None, &mut vec![]).unwrap();
            assert_eq!(body.as_ref().unwrap()["declared_autonomous"], declared);
            let at = chrono::Utc::now().to_rfc3339();
            let mut row = json!({"visibility":"private_included","agent":{
                "agent_id": input["agent_id"], "source":"declared","status":"active",
                "last_heartbeat_at":at,"updated_at":at
            }});
            let ack = |row: &Value| valid_result("agent_heartbeat", &path, body.as_ref(), row);
            assert!(!ack(&row));
            row["agent"]["declared_autonomous"] = json!(declared);
            assert!(ack(&row));
            row["agent"]["declared_autonomous"] = json!(!declared);
            assert!(!ack(&row));
        }
        for (k, v) in [
            ("verified", json!(true)),
            ("autonomous", json!(true)),
            ("declared_autonomous", json!("true")),
            ("declared_autonomous", Value::Null),
            ("source", json!("declared")),
            ("actor", json!("reviewer")),
            ("step_current", json!(3)),
            ("phase", json!("training")),
            ("include_private", json!(false)),
            ("agent_id", json!("a/b")),
            ("ttl_seconds", json!(3601)),
        ] {
            let prior = input.clone();
            input[k] = v;
            assert!(request("agent_heartbeat", &input, None, &mut vec![]).is_err());
            input = prior;
        }
        let mut query = vec![];
        let (method, path, body) = request(
            "agent_delete",
            &json!({"agent_id":"lab:research"}),
            Some("lab"),
            &mut query,
        )
        .unwrap();
        assert_eq!(
            (method, path.as_str(), body),
            (Method::DELETE, "/v1/zoo/agents/lab%3Aresearch", None)
        );
        assert_eq!(query, vec![("org", "lab".into())]);
    }

    #[test]
    fn independent_decisions_never_publish_implicitly() {
        let mut args = json!({"id":"zen7-35b-a3b","decision":"approve","subject_digest":"a".repeat(64),"include_private":true});
        let (_, path, body) = request("review", &args, None, &mut vec![]).unwrap();
        assert_eq!(path, "/v1/zoo/updates");
        assert_eq!(
            body,
            Some(
                json!({"subject_id":args["id"],"action":"approve","subject_digest":args["subject_digest"]})
            )
        );
        assert!(request("publish", &args, None, &mut vec![]).is_err());
        args["id"] = json!("zen7");
        assert!(request("review", &args, None, &mut vec![]).is_err());
    }

    #[test]
    fn editorial_writes_preserve_explicit_clears_and_reject_ambiguous_inputs() {
        let mut args = json!({"id":"zen7-35b-a3b","subject_digest":"b".repeat(64),"include_private":true,"published_claims":[],"publish_gate_receipts":false,"published_summary":""});
        let (_, path, body) = request("publish", &args, None, &mut vec![]).unwrap();
        let body = body.unwrap();
        assert_eq!(path, "/v1/zoo/models/zen7-35b-a3b/publish");
        assert_eq!(body["published_claims"], json!([]));
        assert_eq!(body["publish_gate_receipts"], false);
        assert_eq!(body["published_summary"], "");
        let c = json!({"track":"efficiency","label":"speed / latency_ms","value":"0","methodology":"elapsed time","receipt_ref":"c".repeat(64)});
        args["published_claims"] = json!([c]);
        assert!(request("publish", &args, None, &mut vec![]).is_ok());
        args["published_claims"] = json!([c, c]);
        assert!(request("publish", &args, None, &mut vec![]).is_err());
        args["published_claims"] = json!([c]);
        args["published_claims"][0]["track"] = json!("adaptive_zen8");
        assert!(request("publish", &args, None, &mut vec![]).is_err());
        let mut args = json!({"id":"zen7-35b-a3b","include_private":true});
        assert!(request("retract", &args, None, &mut vec![]).is_err());
        args["claim_id"] = json!("all");
        let (method, path, body) = request("retract", &args, None, &mut vec![]).unwrap();
        assert_eq!(
            (method, path.as_str(), body),
            (
                Method::DELETE,
                "/v1/zoo/models/zen7-35b-a3b/publish/all",
                None
            )
        );
        assert!(!valid_result(
            "retract",
            &path,
            None,
            &json!({"visibility":"private_included","model":{"id":"other"}})
        ));
    }
}
