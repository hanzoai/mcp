use super::*;

pub(super) fn non_empty(opt: &Option<String>) -> Option<&str> {
    opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn encode_component(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub(super) fn with_query(path: &str, query: &[(&str, String)]) -> String {
    if query.is_empty() {
        return path.to_string();
    }
    let qs: Vec<String> = query
        .iter()
        .map(|(k, v)| format!("{k}={}", encode_component(v)))
        .collect();
    format!("{path}?{}", qs.join("&"))
}

pub(super) fn is_not_found_err(e: &anyhow::Error) -> bool {
    if e.downcast_ref::<crate::hanzo_api::SignedOut>().is_some()
        || e.downcast_ref::<crate::hanzo_api::Refusal>().is_some()
    {
        return false;
    }
    let msg = e.to_string();
    msg.starts_with("404:") || (msg.starts_with("job ") && msg.ends_with(" not found"))
}

// A failed collection lookup says nothing about the presence of a job.
pub(super) fn collection_error(e: anyhow::Error) -> anyhow::Error {
    if e.to_string().starts_with("404:") {
        anyhow::anyhow!("Science activity collection unavailable (HTTP 404)")
    } else {
        e
    }
}

pub(super) fn item_matches_id(item: &Value, expected_id: &str) -> bool {
    if ["id", "activityId", "activity_id", "runId", "run_id"]
        .iter()
        .filter_map(|k| item.get(*k).and_then(Value::as_str))
        .any(|v| v == expected_id)
    {
        return true;
    }
    item.get("execution")
        .and_then(|e| {
            ["workflowId", "runId"]
                .iter()
                .filter_map(|k| e.get(*k).and_then(Value::as_str))
                .find(|v| *v == expected_id)
        })
        .is_some()
}

pub(super) fn has_matching_record(body: &Value, expected_id: &str) -> bool {
    const LIST_KEYS: &[&str] = &["data", "runs", "studies", "activities", "jobs", "items"];
    match body {
        Value::Null => false,
        Value::Array(arr) => arr.iter().any(|item| item_matches_id(item, expected_id)),
        Value::Object(obj) => {
            if let Some(up) = obj.get("upstream") {
                if has_matching_record(up, expected_id) {
                    return true;
                }
            }
            for k in LIST_KEYS {
                if let Some(v) = obj.get(*k) {
                    match v {
                        Value::Array(arr) => {
                            return arr.iter().any(|item| item_matches_id(item, expected_id));
                        }
                        Value::Object(_) => {
                            if has_matching_record(v, expected_id) {
                                return true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            item_matches_id(body, expected_id)
        }
        _ => false,
    }
}

/// The record `id` names inside an answer: the matching row of a list, the object a `data` or
/// `upstream` key holds, else the answer as it came.
pub(super) fn record_of(body: &Value, id: &str) -> Value {
    const KEYS: &[&str] = &["data", "runs", "studies", "activities", "jobs", "items"];
    match body {
        Value::Array(rows) => rows
            .iter()
            .find(|r| item_matches_id(r, id))
            .cloned()
            .unwrap_or_else(|| body.clone()),
        Value::Object(obj) => {
            for k in std::iter::once("upstream").chain(KEYS.iter().copied()) {
                if let Some(v) = obj.get(k).filter(|v| has_matching_record(v, id)) {
                    return record_of(v, id);
                }
            }
            body.clone()
        }
        _ => body.clone(),
    }
}

/// `{kind, id, data}`: what `hanzo science status` and `hanzo-research status` answer.
pub(super) fn tag_status_kind(body: Value, kind: &'static str, id: &str) -> Value {
    json!({ "kind": kind, "id": id, "data": record_of(&body, id) })
}

/// `{count, data}` for a list answer, as `hanzo science machines` prints it; `extra` keys lead.
pub(super) fn counted(body: &Value, keys: &[&str], extra: Value) -> Value {
    let rows: Vec<Value> = match body {
        Value::Array(rows) => rows.clone(),
        Value::Object(obj) => keys
            .iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_array).cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let mut out = extra.as_object().cloned().unwrap_or_default();
    out.insert("count".into(), json!(rows.len()));
    out.insert("data".into(), Value::Array(rows));
    Value::Object(out)
}

pub(super) fn apply_limit(mut body: Value, limit: Option<usize>) -> Value {
    let Some(lim) = limit else {
        return body;
    };
    const KEYS: &[&str] = &[
        "runs",
        "studies",
        "activities",
        "jobs",
        "workers",
        "evidence",
        "items",
        "data",
    ];
    match &mut body {
        Value::Array(arr) => arr.truncate(lim),
        Value::Object(obj) => {
            if let Some(up) = obj.get_mut("upstream") {
                *up = apply_limit(std::mem::replace(up, Value::Null), Some(lim));
            } else {
                let mut truncated = false;
                for k in KEYS {
                    if let Some(Value::Array(arr)) = obj.get_mut(*k) {
                        arr.truncate(lim);
                        truncated = true;
                        break;
                    }
                }
                if !truncated {
                    if let Some(Value::Object(inner)) = obj.get_mut("data") {
                        for k in ["runs", "studies", "activities", "jobs", "evidence", "items"] {
                            if let Some(Value::Array(arr)) = inner.get_mut(k) {
                                arr.truncate(lim);
                                break;
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    body
}

pub(super) fn validate_dispatch_kind(
    raw: Option<&str>,
) -> std::result::Result<&'static str, String> {
    match raw.map(str::trim).unwrap_or("").to_lowercase().as_str() {
        "build" => Ok("build"),
        "test" => Ok("test"),
        "train" => Ok("train"),
        "bench" => Ok("bench"),
        "" => Err("kind required for dispatch: one of build, test, train, bench".into()),
        other => Err(format!(
            "kind must be one of: build, test, train, bench (got {other:?})"
        )),
    }
}

pub(super) fn validate_dispatch_id(raw: Option<&str>) -> std::result::Result<&str, String> {
    let id = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("id required for dispatch cancel")?;
    let clean = id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        && !id.chars().all(|c| c == '.');
    if clean {
        Ok(id)
    } else {
        Err(format!("invalid dispatch id {id:?}"))
    }
}

pub(super) fn positive_i64_field(
    name: &str,
    raw: Option<&Value>,
) -> std::result::Result<Option<i64>, String> {
    let Some(v) = raw else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let n = v
        .as_i64()
        .ok_or_else(|| format!("{name} must be a positive integer (> 0)"))?;
    if n <= 0 {
        return Err(format!("{name} must be > 0"));
    }
    Ok(Some(n))
}

pub(super) fn validate_queue_class(raw: Option<&str>) -> std::result::Result<&'static str, String> {
    match raw.map(str::trim).unwrap_or("").to_lowercase().as_str() {
        "" | "p2" => Ok("p2"),
        "p1" => Ok("p1"),
        "p3" => Ok("p3"),
        "p4" => Ok("p4"),
        other => Err(format!(
            "class must be one of: p1, p2, p3, p4 (got {other:?})"
        )),
    }
}

pub(super) fn validate_queue_target(raw: Option<&str>) -> std::result::Result<String, String> {
    let t = raw.map(str::trim).unwrap_or("");
    if t.is_empty() {
        return Ok("any".to_string());
    }
    if t.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        Ok(t.to_string())
    } else {
        Err(format!(
            "invalid target {t:?}: expected node name or \"any\""
        ))
    }
}

pub(super) fn next_gpu_job_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = GPU_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("gpu-{ms}-{seq}")
}

#[derive(Debug, Clone, Default)]
pub(super) struct AgentProvenance {
    pub(super) agent_model: Option<String>,
    pub(super) agent_harness: Option<String>,
    pub(super) mcp_client: String,
    pub(super) experiment_group: Option<String>,
}

pub(super) fn env_non_empty(names: &[&str]) -> Option<String> {
    for name in names {
        if let Ok(v) = std::env::var(name) {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

pub(super) fn resolve_provenance(args: &ResearchArgs, ctx: &Ctx) -> AgentProvenance {
    let agent_model = non_empty(&args.agent_model)
        .map(str::to_string)
        .or_else(|| env_non_empty(&["HANZO_AGENT_MODEL", "AGENT_MODEL"]));
    let agent_harness = non_empty(&args.agent_harness)
        .map(str::to_string)
        .or_else(|| env_non_empty(&["HANZO_AGENT_HARNESS", "AGENT_HARNESS"]));
    let mcp_client = non_empty(&args.mcp_client)
        .map(str::to_string)
        .or_else(|| ctx.client_info().map(str::to_string))
        .or_else(|| env_non_empty(&["HANZO_MCP_CLIENT"]))
        .unwrap_or_else(|| format!("hanzo-mcp@{}", env!("CARGO_PKG_VERSION")));
    let experiment_group = non_empty(&args.experiment_group)
        .map(str::to_string)
        .or_else(|| env_non_empty(&["HANZO_EXPERIMENT_GROUP"]));
    AgentProvenance {
        agent_model,
        agent_harness,
        mcp_client,
        experiment_group,
    }
}

pub(super) fn stamp_provenance_obj(obj: &mut Map<String, Value>, prov: &AgentProvenance) {
    let is_missing = |m: &Map<String, Value>, k: &str| {
        m.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .map(str::is_empty)
            .unwrap_or(true)
    };
    if let Some(ref m) = prov.agent_model {
        if is_missing(obj, "agent_model") {
            obj.insert("agent_model".into(), json!(m));
        }
    }
    if let Some(ref h) = prov.agent_harness {
        if is_missing(obj, "agent_harness") {
            obj.insert("agent_harness".into(), json!(h));
        }
    }
    if !prov.mcp_client.is_empty() && is_missing(obj, "mcp_client") {
        obj.insert("mcp_client".into(), json!(prov.mcp_client));
    }
    if let Some(ref g) = prov.experiment_group {
        if is_missing(obj, "experiment_group") {
            obj.insert("experiment_group".into(), json!(g));
        }
    }
}

pub(super) fn next_run_id(prefix: &str, agent_model: Option<&str>) -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = GPU_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let slug = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect::<String>()
            .trim_matches('-')
            .to_string()
    };
    let p = slug(prefix);
    let p = if p.is_empty() { "run".to_string() } else { p };
    match agent_model.map(slug).filter(|s| !s.is_empty()) {
        Some(m) => format!("{p}-{m}-{ms}-{seq}"),
        None => format!("{p}-{ms}-{seq}"),
    }
}

pub(super) fn prepare_start_payload(
    kind: &str,
    mut payload: Value,
    prov: &AgentProvenance,
) -> Value {
    match kind {
        "experiment" => {
            if let Some(obj) = payload.as_object_mut() {
                if let Some(arr) = obj.get_mut("experiments").and_then(Value::as_array_mut) {
                    for item in arr.iter_mut() {
                        if let Some(m) = item.as_object_mut() {
                            stamp_provenance_obj(m, prov);
                            if m.get("id")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .unwrap_or("")
                                .is_empty()
                            {
                                let pfx = m.get("task").and_then(Value::as_str).unwrap_or("exp");
                                m.insert(
                                    "id".into(),
                                    json!(next_run_id(pfx, prov.agent_model.as_deref())),
                                );
                            }
                        }
                    }
                    return payload;
                }
                if obj.contains_key("subject") || obj.contains_key("kind") {
                    stamp_provenance_obj(obj, prov);
                    if obj
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                    {
                        let pfx = obj.get("task").and_then(Value::as_str).unwrap_or("exp");
                        obj.insert(
                            "id".into(),
                            json!(next_run_id(pfx, prov.agent_model.as_deref())),
                        );
                    }
                    return json!({ "experiments": [payload], "attempts": [] });
                }
            }
            payload
        }
        "study" => payload,
        _ => {
            if let Some(obj) = payload.as_object_mut() {
                if let Some(arr) = obj.get_mut("runs").and_then(Value::as_array_mut) {
                    for item in arr.iter_mut() {
                        if let Some(m) = item.as_object_mut() {
                            stamp_provenance_obj(m, prov);
                            if m.get("id")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .unwrap_or("")
                                .is_empty()
                            {
                                let pfx =
                                    m.get("benchmark").and_then(Value::as_str).unwrap_or("run");
                                m.insert(
                                    "id".into(),
                                    json!(next_run_id(pfx, prov.agent_model.as_deref())),
                                );
                            }
                        }
                    }
                    return payload;
                }
                if obj.contains_key("benchmark") {
                    stamp_provenance_obj(obj, prov);
                    if obj
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                    {
                        let pfx = obj
                            .get("benchmark")
                            .and_then(Value::as_str)
                            .unwrap_or("run");
                        obj.insert(
                            "id".into(),
                            json!(next_run_id(pfx, prov.agent_model.as_deref())),
                        );
                    }
                    return json!({ "runs": [payload] });
                }
            }
            payload
        }
    }
}

/// Resolve the requested mode to the one this door opens. Absent, `research` and
/// the retired `deep` all mean research; any other mode (`search`, `news`) is a
/// different depth with a different price, so it is refused rather than silently
/// answered here — `web_search` is that door.
pub(super) fn mode(requested: Option<&str>) -> Result<&'static str, String> {
    match requested
        .map(str::trim)
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "" | "research" | "deep" => Ok(RESEARCH),
        other => Err(format!(
            "unknown mode {other:?}: research accepts \"research\" (or its retired name \"deep\")"
        )),
    }
}

/// Project one streamed source down to what a citation needs.
pub(super) fn source(v: &Value) -> Value {
    let field = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
    json!({ "url": field("url"), "title": field("title"), "favicon": field("favicon") })
}

/// Fold the answer-engine stream into the one result a tool call returns.
///
/// The terminal `done` frame is authoritative — it carries the checked answer and
/// the sources it actually cites. The `text` deltas rebuild the same answer when
/// a stream ends without reaching `done`, so a truncated report is still an
/// answer rather than nothing; `status` frames are progress and retain nothing.
pub(super) fn fold(events: &[Value]) -> Result<Value, String> {
    let kind = |e: &Value| {
        e.get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };

    if let Some(e) = events.iter().find(|e| kind(e) == "error") {
        return Err(e
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("answer failed")
            .to_string());
    }

    let mut answer = String::new();
    let mut sources: Vec<Value> = Vec::new();
    let mut questions: Vec<Value> = Vec::new();
    let mut done = false;

    for e in events {
        match kind(e).as_str() {
            "text" => answer.push_str(e.get("delta").and_then(Value::as_str).unwrap_or("")),
            "sources" => {
                if let Some(list) = e.get("sources").and_then(Value::as_array) {
                    sources = list.iter().map(source).collect();
                }
            }
            "follow_ups" => {
                if let Some(list) = e.get("questions").and_then(Value::as_array) {
                    questions = list.clone();
                }
            }
            "done" => {
                done = true;
                if let Some(text) = e
                    .get("answer")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    answer = text.to_string();
                }
                if let Some(list) = e
                    .get("sources")
                    .and_then(Value::as_array)
                    .filter(|l| !l.is_empty())
                {
                    sources = list.iter().map(source).collect();
                }
            }
            _ => {}
        }
    }

    if answer.is_empty() {
        return Err("stream ended without an answer".into());
    }
    Ok(json!({
        "mode": RESEARCH,
        "answer": answer,
        "sources": sources,
        "follow_ups": questions,
        "complete": done,
    }))
}
