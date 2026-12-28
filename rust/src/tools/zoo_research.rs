//! Research operations inside Zoo. Comparisons, receipts and release decisions
//! stay on the same server as the Science ledger projection.

use super::{push_scope_query, validate_segment};
use reqwest::Method;
use serde_json::{json, Map, Value};

type Query = Vec<(&'static str, String)>;
type Request = (Method, String, Option<Value>);

fn http_to_ws_base(base: &str) -> String {
    if base
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        format!("wss://{}", &base[8..])
    } else if base
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        format!("ws://{}", &base[7..])
    } else {
        base.to_string()
    }
}

// Discovery only. Private event subscriptions require separate IAM authorization.
pub(super) fn dashboard_links(base: &str, org: &str) -> Value {
    let base = base.trim_end_matches('/');
    let ws = http_to_ws_base(base);
    let dashboard = if base == "https://api.hanzo.ai" {
        "https://zen-zoo.hanzo.app".to_owned()
    } else {
        format!("{base}/v1/zoo/dashboard")
    };
    json!({
        "dashboard_url": dashboard,
        "stream_url": format!("{base}/v1/zoo/stream"),
        "realtime": {
            "protocol": "zap",
            "endpoint": format!("{base}/v1/zap"),
            "ws_endpoint": format!("{ws}/v1/ws"),
            "subjects": {
                "public": format!("t-{org}-zoo.public"),
                "private": format!("t-{org}-zoo.private"),
            },
        },
    })
}

pub(super) fn is_generation(id: &str) -> bool {
    id.trim()
        .to_ascii_lowercase()
        .strip_prefix("zen")
        .is_some_and(|n| {
            !n.is_empty() && !n.starts_with('0') && n.bytes().all(|v| v.is_ascii_digit())
        })
}

// A registry document or HTML page can also be returned with HTTP 200.
pub(crate) fn valid_result(action: &str, row: &Value, private: bool) -> bool {
    if row.as_object().is_none_or(|obj| obj.is_empty())
        || (row.get("operations").is_some() && row.get("stage").is_some())
    {
        return false;
    }
    if row.get("visibility").is_some_and(|v| {
        v != if private {
            "private_included"
        } else {
            "public"
        }
    }) {
        return false;
    }
    match action {
        "fleet" => {
            private
                && row["visibility"] == "private_included"
                && row["sources"]["queue"] == "ready"
                && row["observed_at"].as_str().is_some_and(|s| !s.is_empty())
                && row["summary"].is_object()
                && row["alerts"].is_array()
                && row["org"].as_str().is_some_and(|s| !s.is_empty())
                && row["generated_at"].as_str().is_some_and(|s| !s.is_empty())
                && row["agents"]
                    .as_array()
                    .is_some_and(|a| a.iter().all(super::reports::valid_agent))
                && row["total"].as_u64().is_some_and(|n| {
                    row["data"].as_array().is_some_and(|rows| {
                        rows.len() as u64 <= n && rows.iter().all(valid_fleet_entry)
                    })
                })
        }
        "gates" if row.get("generation").is_some() => row["models"].is_array(),
        "update_gate" | "update_model" => {
            private && row["visibility"] == "private_included" && row["model"]["id"].is_string()
        }
        "status" | "gates" | "verify" => {
            row["gate_specs"].as_array().is_some_and(|specs| {
                !specs.is_empty()
                    && specs.iter().all(|g| {
                        g["id"].is_string()
                            && g["name"].is_string()
                            && g["version"].is_string()
                            && g["required"].is_boolean()
                            && g["receipt_key"].is_string()
                    })
            }) && if action == "status" {
                row["kpis"].is_object()
            } else {
                row["model"]["id"].is_string()
            }
        }
        "add_revision" => row["digest"].is_string() && row["card"]["visibility"] == "private",
        "revisions" => {
            row["total"].is_u64()
                && row["data"].as_array().is_some_and(|rows| {
                    rows.iter()
                        .all(|r| r["card"]["visibility"] == "private" && r["digest"].is_string())
                })
        }
        "portfolio" | "benchmarks" | "compare" | "leaderboard" | "pareto" | "experiments"
        | "hypotheses" | "claims" | "receipts" | "papers" | "evaluations" | "replications"
        | "contributions" | "rewards" | "optimizations" | "verifications" | "challenges"
        | "releases" => row["data"].is_array() && row["total"].is_u64(),
        _ => true,
    }
}

fn valid_fleet_entry(row: &Value) -> bool {
    let present = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty());
    if !present(&row["id"]) || row["source"] != "compute" || !present(&row["status"]) {
        return false;
    }
    match row["kind"].as_str() {
        Some("worker") => row["worker"]["id"] == row["id"] && row.get("job").is_none(),
        Some("job") => {
            let j = &row["job"];
            if row.get("worker").is_some()
                || !present(&j["job_id"])
                || !present(&j["namespace"])
                || !present(&j["run_id"])
            {
                return false;
            }
            if row["status"] != "running" {
                return true;
            }
            j["state"] == "running"
                && j["claim"] == "signed_device"
                && j["heartbeat_state"] == "fresh"
                && j["attempt"].as_u64().is_some_and(|n| n > 0)
                && present(&j["claimed_worker"])
                && present(&j["worker_observed_at"])
                && present(&j["heartbeat"])
                && present(&j["lease_expiry"])
                && j.get("closed").is_none()
        }
        _ => false,
    }
}

// Live discovery accepts only applicable filters. Never silently broaden an
// unsupported project, study or historical query to the active IAM workspace.
pub(crate) fn live_request(args: &Value, q: &mut Query) -> Result<String, String> {
    if args.as_object().is_none_or(|o| {
        o.keys().any(|k| {
            !matches!(
                k.as_str(),
                "action" | "subaction" | "system" | "status" | "since" | "cursor" | "limit"
            )
        })
    }) {
        return Err(
            "Live accepts system, status, since, cursor and limit in the current IAM project"
                .into(),
        );
    }
    if let Some(v) = args.get("subaction") {
        if !v
            .as_str()
            .is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "live" | "who"))
        {
            return Err("Invalid live subaction".into());
        }
    }
    let mut args = args.clone();
    if let Some(model) = args.get("system").cloned() {
        args["model"] = model;
    }
    let (_, path, _) = request("fleet", &args, None, Some(true), q)?;
    Ok(path)
}

pub(super) fn needs_iam(action: &str) -> bool {
    matches!(action, "add_revision" | "revisions" | "fleet")
}

fn optional<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    args.get(key)
        .map(|v| {
            v.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("{key} must be non-empty text"))
        })
        .transpose()
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    optional(args, key)?.ok_or_else(|| format!("{key} required"))
}

fn positive(q: &mut Query, args: &Value, key: &'static str) -> Result<(), String> {
    if let Some(v) = args.get(key) {
        let n = v
            .as_u64()
            .filter(|v| (1..=9_007_199_254_740_991).contains(v))
            .ok_or_else(|| format!("{key} must be a positive integer"))?;
        q.push((key, n.to_string()));
    }
    Ok(())
}

fn revision(args: &Value, org: Option<&str>) -> Result<Value, String> {
    if optional(args, "visibility")?.is_some_and(|v| v != "private") {
        return Err("revisions must be private".into());
    }
    if args.get("certified").is_some() {
        return Err("certification is derived by Zoo".into());
    }
    let phase = required(args, "phase")?;
    if !matches!(
        phase,
        "design" | "training" | "evaluation" | "review" | "archived"
    ) {
        return Err("unknown revision phase".into());
    }
    let mut card = Map::new();
    card.insert("visibility".into(), json!("private"));
    for key in ["model", "family", "phase", "summary"] {
        card.insert(key.into(), json!(required(args, key)?));
    }
    if let Some(org) = org {
        card.insert("org".into(), json!(org));
    }
    for key in [
        "run_id",
        "job_id",
        "parent",
        "checkpoint_sha256",
        "format",
        "base_repository",
        "base_revision",
    ] {
        if let Some(v) = optional(args, key)? {
            card.insert(key.into(), json!(v));
        }
    }
    if card.contains_key("checkpoint_sha256") != card.contains_key("format") {
        return Err("checkpoint_sha256 and format must be supplied together".into());
    }
    if card.contains_key("base_repository") != card.contains_key("base_revision") {
        return Err("base_repository and base_revision must be supplied together".into());
    }
    if card.contains_key("parent") && card.contains_key("base_repository") {
        return Err("choose a private parent or a listed base".into());
    }
    if phase == "review" && !(card.contains_key("run_id") && card.contains_key("checkpoint_sha256"))
    {
        return Err("review needs a run and checkpoint".into());
    }
    Ok(Value::Object(card))
}

pub(super) fn request(
    action: &str,
    args: &Value,
    org: Option<&str>,
    private: Option<bool>,
    q: &mut Query,
) -> Result<Request, String> {
    if action == "add_revision" {
        return Ok((
            Method::POST,
            "/v1/zoo/revisions".into(),
            Some(revision(args, org)?),
        ));
    }
    let model = match (optional(args, "model")?, optional(args, "id")?) {
        (Some(a), Some(b)) if a != b => return Err("model and id must agree".into()),
        (a, b) => a.or(b),
    };
    let scope = match action {
        "revisions" => None,
        "fleet" if private == Some(false) => return Err("fleet requires private access".into()),
        "fleet" => Some(true),
        _ => private,
    };
    push_scope_query(q, org, scope);
    if matches!(action, "gates" | "verify" | "lineage" | "artifacts") {
        let id = validate_segment(model.unwrap_or_default(), "model")?;
        if is_generation(&id) {
            if action == "gates" {
                return Ok((Method::GET, format!("/v1/zoo/generations/{id}"), None));
            }
            if action == "verify" {
                return Err("verify requires an exact model ID".into());
            }
        }
        let route = if action == "verify" { "gates" } else { action };
        return Ok((Method::GET, format!("/v1/zoo/models/{id}/{route}"), None));
    }
    if action == "status" {
        return Ok((Method::GET, "/v1/zoo".into(), None));
    }
    if action == "portfolio" {
        return Ok((Method::GET, format!("/v1/zoo/{action}"), None));
    }
    if let Some(id) = model {
        q.push(("model", id.to_owned()));
    }
    if action == "fleet" {
        if let Some(v) = args.get("history") {
            if v.as_bool().ok_or("history must be a boolean")? {
                q.push(("history", "true".to_owned()));
            }
        }
        for key in ["status", "since", "cursor"] {
            if let Some(value) = optional(args, key)? {
                q.push((key, value.to_owned()));
            }
        }
        positive(q, args, "limit")?;
        if args["limit"].as_u64().is_some_and(|n| n > 200) {
            return Err("fleet limit must be 1–200".into());
        }
        return Ok((Method::GET, "/v1/zoo/fleet".into(), None));
    }
    if action == "revisions" {
        positive(q, args, "page")?;
        return Ok((Method::GET, "/v1/zoo/revisions".into(), None));
    }
    for key in ["domain", "benchmark", "cursor"] {
        if let Some(value) = optional(args, key)? {
            q.push((key, value.to_owned()));
        }
    }
    positive(q, args, "limit")?;
    if matches!(action, "benchmarks" | "compare" | "pareto" | "leaderboard") {
        if action != "benchmarks" {
            q.push(("view", action.to_owned()));
        }
        for key in ["metric", "track", "axis"] {
            if let Some(value) = optional(args, key)? {
                if key == "axis"
                    && !matches!(value, "latency" | "memory" | "cost" | "active_parameters")
                {
                    return Err("unknown resource axis".into());
                }
                q.push((key, value.to_owned()));
            }
        }
        if action == "compare" {
            let models = args
                .get("models")
                .and_then(Value::as_array)
                .filter(|v| v.len() >= 2 && model.is_none())
                .ok_or("compare needs at least two models")?;
            let mut ids = Vec::with_capacity(models.len());
            for v in models {
                let id = v.as_str().unwrap_or_default().trim();
                validate_segment(id, "models")?;
                if id.contains(',') || ids.contains(&id) {
                    return Err("use distinct model IDs without commas".into());
                }
                ids.push(id);
            }
            q.push(("models", ids.join(",")));
        }
        return Ok((Method::GET, "/v1/zoo/benchmarks".into(), None));
    }
    // execute has already restricted action to the registered vocabulary.
    Ok((Method::GET, format!("/v1/zoo/{action}"), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_stream_and_native_topics_have_distinct_urls() {
        let links = dashboard_links("https://api.hanzo.ai/", "lab");
        assert_eq!(links["dashboard_url"], "https://zen-zoo.hanzo.app");
        assert_eq!(links["stream_url"], "https://api.hanzo.ai/v1/zoo/stream");
        assert_eq!(links["realtime"]["protocol"], "zap");
        assert_eq!(links["realtime"]["endpoint"], "https://api.hanzo.ai/v1/zap");
        assert_eq!(links["realtime"]["ws_endpoint"], "wss://api.hanzo.ai/v1/ws");
        assert_eq!(
            links["realtime"]["subjects"],
            json!({"public":"t-lab-zoo.public","private":"t-lab-zoo.private"})
        );
        let local = dashboard_links("http://localhost:3000", "lab");
        assert_eq!(
            local["dashboard_url"],
            "http://localhost:3000/v1/zoo/dashboard"
        );
        assert_eq!(
            local["realtime"]["ws_endpoint"],
            "ws://localhost:3000/v1/ws"
        );
    }

    #[test]
    fn live_is_scoped_to_zoo_and_never_infers_from_a_run() {
        let mut q = vec![];
        let path = live_request(
            &json!({"action":"live","system":"zen7","limit":1,"cursor":"next"}),
            &mut q,
        )
        .unwrap();
        assert_eq!(path, "/v1/zoo/fleet");
        for (k, v) in [
            ("include_private", "true"),
            ("model", "zen7"),
            ("limit", "1"),
            ("cursor", "next"),
        ] {
            assert!(q.contains(&(k, v.to_string())));
        }
        assert!(live_request(
            &json!({"action":"scientists","subaction":"who"}),
            &mut vec![]
        )
        .is_ok());
        for args in [
            json!({"study":"study"}),
            json!({"project":"other"}),
            json!({"history":true}),
            json!({"limit":201}),
        ] {
            assert!(live_request(&args, &mut vec![]).is_err());
        }
        assert!(!valid_result("fleet", &json!({"data":[],"total":0}), true));
        assert!(!valid_fleet_entry(
            &json!({"source":"compute","kind":"job","status":"running","id":"job",
            "job":{"namespace":"runs","job_id":"job","run_id":"run","state":"running","target":"lane","heartbeat_state":"fresh"}})
        ));
    }

    #[test]
    fn fleet_requires_iam_and_keeps_scope_and_cursor() {
        let args = json!({"history":true,"model":"zen7","limit":1,"cursor":"1"});
        let mut pairs = vec![];
        let (method, path, body) =
            request("fleet", &args, Some("hanzo"), None, &mut pairs).unwrap();
        assert!(needs_iam("fleet"));
        assert_eq!(method, Method::GET);
        assert_eq!(path, "/v1/zoo/fleet");
        assert!(body.is_none());
        for (key, val) in [
            ("org", "hanzo"),
            ("include_private", "true"),
            ("history", "true"),
            ("model", "zen7"),
            ("limit", "1"),
            ("cursor", "1"),
        ] {
            assert!(pairs.contains(&(key, val.to_owned())));
        }
        assert!(request("fleet", &args, None, Some(false), &mut vec![]).is_err());
        assert!(request("fleet", &json!({"limit":201}), None, None, &mut vec![]).is_err());
    }
}
