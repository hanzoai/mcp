//! Attribution is a declaration, never a model attestation or an authorization.
use serde_json::{json, Map, Value};

fn identity(raw: Option<&Value>) -> Result<Value, String> {
    if raw.is_some_and(|v| !v.is_object()) {
        return Err("scientist must be an object".into());
    }
    let mut out = json!({"schema":"scientist/v1","source":"declared","mcp_version":env!("CARGO_PKG_VERSION")});
    for key in [
        "agent_id",
        "model",
        "model_revision",
        "reasoning_effort",
        "harness",
        "harness_revision",
        "protocol",
        "trial",
    ] {
        let configured =
            std::env::var(format!("HANZO_SCIENTIST_{}", key.to_ascii_uppercase())).ok();
        let label = match raw.and_then(|v| v.get(key)) {
            Some(value) => value
                .as_str()
                .ok_or_else(|| format!("invalid scientist.{key}"))?,
            None => configured.as_deref().unwrap_or("unknown"),
        }
        .trim();
        if label.is_empty()
            || label.len() > 128
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:/@+".contains(&b))
        {
            return Err(format!("invalid scientist.{key}"));
        }
        out[key] = json!(label);
    }
    Ok(out)
}

fn declared_identity(raw: Option<&Value>, row: &mut Map<String, Value>) -> Result<Value, String> {
    let mut who = raw.cloned().unwrap_or_else(|| json!({}));
    if let Some(obj) = who.as_object_mut() {
        for (key, source) in [("model", "agent_model"), ("harness", "agent_harness")] {
            if let Some(value) = row.get(source).and_then(Value::as_str) {
                obj.entry(key).or_insert_with(|| json!(value));
            }
        }
    }
    let identity = identity(Some(&who))?;
    // Keep cloud correlation and the scientist receipt consistent on mixed batches.
    for (field, flat) in [("model", "agent_model"), ("harness", "agent_harness")] {
        if identity[field] != "unknown" || row.contains_key(flat) {
            row.insert(flat.into(), identity[field].clone());
        }
    }
    Ok(identity)
}

pub(super) fn prepare_job(
    input: &mut Map<String, Value>,
    kind: &str,
    who: Option<&Value>,
) -> Result<(), String> {
    if kind == "hanzod.run" {
        let n = input
            .get("memory_gb")
            .and_then(Value::as_f64)
            .filter(|v| *v >= 1. && *v <= u32::MAX as f64 && v.fract() == 0.)
            .ok_or("hanzod.run requires memory_gb in whole GiB")?;
        input.insert("memory_gb".into(), json!(n as u64));
    }
    let inline = input.remove("scientist");
    let metadata = declared_identity(who.or(inline.as_ref()), input)?;
    input.insert("scientist".into(), metadata);
    Ok(())
}

pub(super) fn record(
    endpoint: &str,
    mut body: Value,
    who: Option<&Value>,
) -> Result<Value, String> {
    let key = endpoint.rsplit('/').next().unwrap_or_default();
    if !body.is_object() {
        return Err("expected an object or an envelope".into());
    }
    if body.get(key).is_none() {
        if body
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| id.trim().is_empty())
        {
            return Err(format!("expected id or {key}"));
        }
        body = json!({(key):[body]});
    }
    let rows = body[key]
        .as_array_mut()
        .filter(|rows| !rows.is_empty())
        .ok_or("empty or invalid envelope")?;
    for value in rows {
        let row = value.as_object_mut().ok_or("invalid row")?;
        if key == "runs" {
            let inline = row.remove("scientist");
            let declared = inline.as_ref().or(who);
            // Keep historical author strings intact during imports.
            if row
                .get("by")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                if declared.is_some() {
                    return Err("supply either by or scientist".into());
                }
            } else {
                let scientist = declared_identity(declared, row)?;
                row.insert("by".into(), Value::String(scientist.to_string()));
            }
        }
    }
    Ok(body)
}

pub(super) fn report(body: &Value, study: &str, benchmark: &str) -> Result<Value, String> {
    let rows = match &body["data"] {
        Value::Array(v) => v.as_slice(),
        Value::Null if body["total"] == 0 => &[],
        _ => return Err("missing runs".into()),
    };
    if body["total"].as_u64() != Some(rows.len() as u64) {
        return Err("incomplete runs page".into());
    }
    let mut groups = std::collections::BTreeMap::<String, Value>::new();
    let mut missing = vec![];
    for row in rows
        .iter()
        .filter(|r| r["study"] == study && r["benchmark"] == benchmark)
    {
        let who: Value = serde_json::from_str(row["by"].as_str().unwrap_or("")).unwrap_or_default();
        let mut key = json!({});
        // Legacy runs can be reviewed but must not be pooled with declared efforts.
        key["reasoning_effort"] = json!(who["reasoning_effort"].as_str().unwrap_or("unknown"));
        let mut incomplete = who["schema"] != "scientist/v1";
        for field in [
            "agent_id",
            "model",
            "model_revision",
            "harness",
            "harness_revision",
            "mcp_version",
            "protocol",
            "trial",
        ] {
            incomplete |= who[field]
                .as_str()
                .is_none_or(|s| s.trim().is_empty() || s.eq_ignore_ascii_case("unknown"));
            key[field] = who[field].clone();
        }
        if incomplete {
            missing.push(row["id"].clone());
            continue;
        }
        for field in [
            "study",
            "benchmark",
            "project",
            "split",
            "system",
            "version",
            "candidate",
            "dataset_digest",
            "prompt_digest",
        ] {
            key[field] = row[field].clone();
        }
        let group = groups
            .entry(key.to_string())
            .or_insert_with(|| json!({"key":key,"attempts":[]}));
        group["attempts"].as_array_mut().unwrap().push(json!({"id":row["id"],"attempt":who["attempt"],"completion":row["completion"],"measures":row["measures"],"worker":who["worker"]}));
    }
    Ok(
        json!({"scope":"observed_only","identity":"declared","ranking":false,"groups":groups.into_values().collect::<Vec<_>>(),"unattributed_run_ids":missing}),
    )
}

#[test]
fn retries_and_unknowns() {
    let mut who = json!({"schema":"scientist/v1","agent_id":"a","model":"m","model_revision":"1","harness":"h","harness_revision":"2","mcp_version":"3","protocol":"p","trial":"t"});
    let row = |id: u32, w: &Value| json!({"study":"s","benchmark":"b","id":id,"by":w.to_string()});
    let a = row(1, &who);
    who["attempt"] = json!(2);
    let b = row(2, &who);
    who["harness_revision"] = json!("3");
    let c = row(3, &who);
    who["model"] = json!("unknown");
    let d = row(4, &who);
    let mut page = json!({"total":4,"data":[a,b,c,d]});
    let r = report(&page, "s", "b").unwrap();
    assert_eq!(r["groups"].as_array().unwrap().len(), 2);
    assert_eq!(r["groups"][0]["attempts"].as_array().unwrap().len(), 2);
    assert_eq!(r["unattributed_run_ids"], json!([4]));
    page["total"] = json!(5);
    assert!(report(&page, "s", "b").is_err());
}

fn candidate_ref(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// This route reads complete registration sets. It never submits a run or
/// treats a "missing" canonical score as permission to re-dispatch.
pub(super) fn expected_filters(params: &Value) -> Result<Vec<(&'static str, String)>, String> {
    let mut filters = Vec::new();
    let mut fields = params.as_object().ok_or("expected an object")?.clone();
    fields.remove("action");
    for (name, aliases) in [
        ("project", &["project"][..]),
        ("study", &["study", "study_id", "studyId"][..]),
        ("run_id", &["run_id", "runId", "id"][..]),
        ("candidate", &["candidate"][..]),
    ] {
        let mut value = None;
        for key in aliases {
            if let Some(raw) = fields.remove(*key) {
                let s = raw
                    .as_str()
                    .ok_or_else(|| format!("invalid {name}"))?
                    .trim();
                if s.is_empty()
                    || s.chars().any(char::is_control)
                    || (name == "candidate" && !candidate_ref(s))
                    || value.as_deref().is_some_and(|old: &str| old != s)
                {
                    return Err(format!("invalid or conflicting {name}"));
                }
                value = Some(s.to_owned());
            }
        }
        if let Some(v) = value {
            filters.push((name, v));
        }
    }
    if !fields.is_empty() || filters.is_empty() {
        return Err(
            "expected_runs reads a complete set scoped by project, study, run_id or candidate"
                .into(),
        );
    }
    Ok(filters)
}

pub(super) fn check_expected(body: &Value, query: &[(&str, String)]) -> Result<(), &'static str> {
    let rows = body["data"].as_array().ok_or("missing registration data")?;
    let mut seen = std::collections::HashSet::new();
    let (mut complete, mut missing) = (0, 0);
    for row in rows {
        let project = row["project"].as_str().ok_or("missing project")?;
        let candidate = row["candidate"].as_str().ok_or("missing candidate")?;
        let run = row["run_id"].as_str().ok_or("missing run_id")?;
        if !candidate_ref(candidate)
            || ["run_id", "study", "benchmark"].iter().any(|key| {
                row[*key]
                    .as_str()
                    .is_none_or(|s| s.is_empty() || s != s.trim())
            })
            || query
                .iter()
                .any(|(k, v)| row[*k].as_str() != Some(v.as_str()))
            || !seen.insert((project, candidate, run))
        {
            return Err("invalid, duplicate or out-of-scope registration");
        }
        match row["status"].as_str() {
            Some("complete") => complete += 1,
            Some("missing") => missing += 1,
            Some("partial" | "inconsistent" | "unknown" | "mismatched" | "untagged") => (),
            _ => return Err("unknown registration status"),
        }
    }
    let total = rows.len() as u64;
    for (key, n) in [
        ("total", total),
        ("complete", complete),
        ("missing", missing),
        ("unresolved", total - complete),
    ] {
        if body[key].as_u64() != Some(n) {
            return Err("truncated or inconsistent registration totals");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registrations_require_valid_status_counts_and_unique_scope() {
        let filters = expected_filters(&json!({"runId":"r","study_id":"s"})).unwrap();
        assert_eq!(filters, vec![("study", "s".into()), ("run_id", "r".into())]);
        let statuses = [
            "complete",
            "missing",
            "partial",
            "inconsistent",
            "unknown",
            "mismatched",
            "untagged",
        ];
        let rows: Vec<_> = statuses.iter().enumerate().map(|(i, status)| json!({
            "project":format!("p{i}"), "run_id":"r", "study":"s", "benchmark":"b", "status":status,
            "candidate":format!("sha256:{}", "1".repeat(64))
        })).collect();
        let body = json!({"total":7, "complete":1,"missing":1,"unresolved":6,"data":rows});
        check_expected(&body, &filters).unwrap();
        for k in ["total", "missing", "unresolved", "complete"] {
            let mut bad = body.clone();
            bad[k] = json!(false);
            assert!(check_expected(&bad, &filters).is_err());
        }
        for (k, v) in [
            ("status", "invalid"),
            ("candidate", "sha256:abc"),
            ("study", "other"),
            ("benchmark", ""),
        ] {
            let mut bad = body.clone();
            bad["data"][0][k] = json!(v);
            assert!(check_expected(&bad, &filters).is_err());
        }
    }

    #[test]
    fn raw_study_and_wrapped_replay_match() {
        let study = json!({"id":"trial"});
        let req = record("/v1/research/studies", study.clone(), None).unwrap();
        assert_eq!(req, json!({"studies":[study]}));
        assert_eq!(
            record("/v1/research/studies", req.clone(), None).unwrap(),
            req
        );
        assert!(record("/v1/research/runs", json!({"runs":[]}), None).is_err());
    }
    #[test]
    fn scientists_are_distinct_from_subjects() {
        let args = json!({"runs":[{"id":"a","system":"zen7","scientist":{"model":"fable-5.2"}},{"id":"b","system":"zen7","scientist":{"model":"gpt6.3-astra"}}]});
        let req = record("/v1/research/runs", args, None).unwrap();
        for (i, name) in ["fable-5.2", "gpt6.3-astra"].iter().enumerate() {
            let row = &req["runs"][i];
            assert_eq!(row["system"], "zen7");
            let meta: Value = serde_json::from_str(row["by"].as_str().unwrap()).unwrap();
            assert_eq!(meta["model"], *name);
            assert_eq!(row["agent_model"], *name);
            assert_eq!(meta["source"], "declared");
        }
        assert_eq!(record("/v1/research/runs", req.clone(), None).unwrap(), req);
    }
    #[test]
    fn effort_splits_otherwise_identical_attempts() {
        let who = json!({"agent_id":"science","model_revision":"1","harness_revision":"2","protocol":"p","trial":"t"});
        let mut rows = Vec::new();
        for effort in ["high", "low"] {
            let mut actor = who.clone();
            actor["reasoning_effort"] = json!(effort);
            rows.push(json!({"id":effort,"study":"s","benchmark":"b","agent_model":"m","agent_harness":"h","scientist":actor}));
        }
        let req = record("/v1/research/runs", json!({"runs":rows}), None).unwrap();
        let result = report(&json!({"total":2,"data":req["runs"]}), "s", "b").unwrap();
        assert_eq!(result["groups"].as_array().unwrap().len(), 2);
        assert_eq!(result["groups"][0]["key"]["model"], "m");
    }
    #[test]
    fn jobs_match_worker_contract() {
        let mut job = Map::new();
        assert!(prepare_job(&mut job, "hanzod.run", None).is_err());
        job.insert("memory_gb".into(), json!(1.5));
        assert!(prepare_job(&mut job, "hanzod.run", None).is_err());
        job.insert("memory_gb".into(), json!(2.0));
        let who =
            json!({"agent_id":"codex","model":"unknown","harness":"gen","unknown_field":"discard"});
        prepare_job(&mut job, "hanzod.run", Some(&who)).unwrap();
        assert_eq!(job["memory_gb"].as_u64(), Some(2));
        assert_eq!(job["scientist"]["model"], "unknown");
        assert!(job["scientist"].get("unknown_field").is_none());
        assert!(identity(Some(&json!({"model":"bad\ninput"}))).is_err());
    }
}
