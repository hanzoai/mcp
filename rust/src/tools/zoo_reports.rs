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
        if !seen.insert((track, label, receipt.clone())) {
            return Err("Duplicate claim".into());
        }
        let mut row = json!({
            "label": label, "track": track, "receipt_ref": receipt,
            "value": text(&c["value"],"value",64,true)?,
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
            k == "agent_id"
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
        && present(&row["agent_id"])
        && present(&row["last_heartbeat_at"])
        && present(&row["updated_at"])
        && present(&row["status"])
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
                row["model_slug"] == b["subject_id"] && row["receipt_ref"] == b["subject_digest"]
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
                    && agent["status"] == b["status"].as_str().unwrap_or("active")
            });
    }
    let model = &row["model"];
    if !model["id"].as_str().is_some_and(|id| {
        !id.is_empty()
            && path
                .split('/')
                .nth(4)
                .is_some_and(|s| s.eq_ignore_ascii_case(id))
    }) {
        return false;
    }
    let publication = model.get("publication");
    match action {
        "publish" => body.is_some_and(|b| {
            publication.is_some_and(|p| p["subject_digest"] == b["subject_digest"])
        }),
        "retract" => publication
            .is_none_or(|p| p.is_object() && p.get("subject_digest").is_none_or(|d| d == "")),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for (k, v) in [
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
