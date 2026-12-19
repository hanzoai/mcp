//! Cloud-backed web tools (HIP-0300).
//!
//! - `web_search` → GET  /v1/websearch/search (Bing meta-search)
//! - `web_read`   → POST /v1/crawl            (URL → clean markdown, Crawl4AI)
//! - `research`   → POST /v1/ask              (streamed, source-cited report)
//!
//! The local `fetch` tool keeps direct HTTP (`request`/`fetch`/`download`) and a
//! DuckDuckGo fallback; these route through the platform for ranked results and
//! markdown extraction. Hybrid: local for a raw byte fetch, cloud for reading.
//!
//! All three are the ONE web capability, at three depths — a snippet, a page, a
//! report — so `ToolsConfig::web_search` governs the whole of it. Research is
//! not a second capability to toggle: it is search + read + synthesis run
//! server-side, where the loop is bounded and billed.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use async_trait::async_trait;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{envelope_err, envelope_ok, refused};
use crate::context::Ctx;
use crate::hanzo_api::HanzoApi;
use crate::{MCPTool, ToolResult};

fn require_key(
    api: &HanzoApi,
    tool: &'static str,
    action: &'static str,
) -> Option<Result<ToolResult>> {
    if api.has_key() {
        None
    } else {
        Some(Ok(ToolResult::ok(envelope_err(
            tool,
            action,
            "NO_API_KEY",
            crate::hanzo_api::NO_KEY,
        ))))
    }
}

// ---------------------------------------------------------------------------
// web_search → GET /v1/websearch/search
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct WebSearchArgs {
    #[serde(alias = "q", alias = "query")]
    query: Option<String>,
}

pub struct WebSearchTool {
    api: HanzoApi,
}

impl WebSearchTool {
    pub fn new() -> Self {
        Self {
            api: HanzoApi::from_env(),
        }
    }
    pub fn schema() -> Value {
        json!({
            "name": "web_search",
            "description": "Web search via api.hanzo.ai (Bing meta-search). Returns ranked {url,title,content} results.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query" }
                },
                "required": ["query"]
            }
        })
    }
}

impl Default for WebSearchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }
    fn description(&self) -> &str {
        "Web search via api.hanzo.ai (Bing meta-search)"
    }
    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }
    async fn execute(&self, params: Value) -> Result<ToolResult> {
        if let Some(r) = require_key(&self.api, "web_search", "search") {
            return r;
        }
        let args: WebSearchArgs = serde_json::from_value(params).unwrap_or_default();
        let query = match args.query.filter(|q| !q.trim().is_empty()) {
            Some(q) => q,
            None => {
                return Ok(ToolResult::ok(envelope_err(
                    "web_search",
                    "search",
                    "INVALID_ARGS",
                    "query required",
                )))
            }
        };
        let q = [("q", query)];
        Ok(match self.api.get("/v1/websearch/search", &q).await {
            Ok(body) => ToolResult::ok(envelope_ok("web_search", "search", body)),
            Err(e) => ToolResult::ok(envelope_err(
                "web_search",
                "search",
                "UPSTREAM",
                e.to_string(),
            )),
        })
    }
}

// ---------------------------------------------------------------------------
// web_read → POST /v1/crawl
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct WebReadArgs {
    url: Option<String>,
}

pub struct WebReadTool {
    api: HanzoApi,
}

impl WebReadTool {
    pub fn new() -> Self {
        Self {
            api: HanzoApi::from_env(),
        }
    }
    pub fn schema() -> Value {
        json!({
            "name": "web_read",
            "description": "Read a URL as clean markdown via api.hanzo.ai (Crawl4AI).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "URL to read" }
                },
                "required": ["url"]
            }
        })
    }
}

impl Default for WebReadTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for WebReadTool {
    fn name(&self) -> &str {
        "web_read"
    }
    fn description(&self) -> &str {
        "Read a URL as clean markdown via api.hanzo.ai (Crawl4AI)"
    }
    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }
    async fn execute(&self, params: Value) -> Result<ToolResult> {
        if let Some(r) = require_key(&self.api, "web_read", "read") {
            return r;
        }
        let args: WebReadArgs = serde_json::from_value(params).unwrap_or_default();
        let url = match args.url.filter(|u| !u.trim().is_empty()) {
            Some(u) => u,
            None => {
                return Ok(ToolResult::ok(envelope_err(
                    "web_read",
                    "read",
                    "INVALID_ARGS",
                    "url required",
                )))
            }
        };
        let body = json!({ "url": url });
        Ok(match self.api.post("/v1/crawl", body).await {
            Ok(body) => ToolResult::ok(envelope_ok("web_read", "read", body)),
            Err(e) => ToolResult::ok(envelope_err("web_read", "read", "UPSTREAM", e.to_string())),
        })
    }
}

// ---------------------------------------------------------------------------
// research → POST /v1/ask (mode=research)
// ---------------------------------------------------------------------------

/// The live mode name. `deep` is its retired name and resolves to this, exactly
/// as the server resolves it (cloud `apps/answer/mode.go`).
#[path = "science.rs"]
mod science;
const RESEARCH: &str = "research";

const GPU_ACTIVITIES_PATH: &str = "/v1/workflow/namespaces/gpu-jobs/activities";
const FLEET_WORKERS_PATH: &str = "/v1/compute/fleet/workers";
const GPU_SCHEDULES_PATH: &str = "/v1/workflow/namespaces/gpu-jobs/schedules";
const RESEARCH_DISPATCH_PATH: &str = "/v1/research/dispatch";

static GPU_JOB_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Default, Deserialize)]
struct ResearchArgs {
    action: Option<String>,
    #[serde(alias = "op")]
    subaction: Option<String>,
    #[serde(alias = "q")]
    query: Option<String>,
    mode: Option<String>,
    id: Option<String>,
    #[serde(alias = "runId")]
    run_id: Option<String>,
    benchmark: Option<String>,
    system: Option<String>,
    study: Option<String>,
    completion: Option<String>,
    project: Option<String>,
    // Cross-agent science & research provenance + correlation filters
    #[serde(alias = "agentModel")]
    agent_model: Option<String>,
    #[serde(alias = "agentHarness")]
    agent_harness: Option<String>,
    #[serde(alias = "mcpClient")]
    mcp_client: Option<String>,
    #[serde(alias = "experimentGroup")]
    experiment_group: Option<String>,
    #[serde(alias = "baselineModel")]
    baseline_model: Option<String>,
    #[serde(alias = "baselineHarness")]
    baseline_harness: Option<String>,
    metric: Option<String>,
    category: Option<String>,
    source: Option<String>,
    family: Option<String>,
    frontier: Option<bool>,
    baseline: Option<String>,
    candidate: Option<String>,
    run_a: Option<String>,
    run_b: Option<String>,
    a: Option<String>,
    b: Option<String>,
    sha256: Option<String>,
    content_b64: Option<String>,
    kind: Option<String>,
    idempotency_key: Option<String>,
    scientist: Option<Value>,
    // Unified fleet GPU queue parameters (action=queue)
    target: Option<String>,
    class: Option<String>,
    command: Option<String>,
    required_backend: Option<String>,
    #[serde(alias = "excludeBusy")]
    exclude_busy: Option<bool>,
    memory_gb: Option<f64>,
    disk_gb: Option<f64>,
    max_compute_seconds: Option<i64>,
    candidate_id: Option<String>,
    study_id: Option<String>,
    // Managed science dispatch parameters (action=dispatch / action=cancel)
    repo: Option<String>,
    #[serde(rename = "ref", alias = "git_ref")]
    git_ref: Option<String>,
    experiment_id: Option<String>,
    #[serde(alias = "budgetMicroUsd")]
    budget_micro_usd: Option<Value>,
    #[serde(alias = "timeoutSeconds")]
    timeout_seconds: Option<Value>,
    sync_cloud: Option<bool>,
    reason: Option<String>,
    cursor: Option<String>,
    #[serde(alias = "pageSize")]
    page_size: Option<u64>,
    limit: Option<usize>,
    body: Option<Value>,
}

fn non_empty(opt: &Option<String>) -> Option<&str> {
    opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn encode_component(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn with_query(path: &str, query: &[(&str, String)]) -> String {
    if query.is_empty() {
        return path.to_string();
    }
    let qs: Vec<String> = query
        .iter()
        .map(|(k, v)| format!("{k}={}", encode_component(v)))
        .collect();
    format!("{path}?{}", qs.join("&"))
}

fn is_not_found_err(e: &anyhow::Error) -> bool {
    if e.downcast_ref::<crate::hanzo_api::SignedOut>().is_some()
        || e.downcast_ref::<crate::hanzo_api::Refusal>().is_some()
    {
        return false;
    }
    let msg = e.to_string();
    let lower = msg.to_ascii_lowercase();
    msg.starts_with("404:")
        || msg.starts_with("404 ")
        || lower.contains("not found")
        || lower.contains("not_found")
}

fn has_records(body: &Value) -> bool {
    const LIST_KEYS: &[&str] = &["data", "runs", "studies", "activities", "jobs", "items"];
    match body {
        Value::Null => false,
        Value::Array(arr) => !arr.is_empty(),
        Value::Object(obj) => {
            if obj.is_empty() {
                return false;
            }
            let mut saw_container = false;
            for k in LIST_KEYS {
                if let Some(v) = obj.get(*k) {
                    match v {
                        Value::Array(arr) => {
                            saw_container = true;
                            if !arr.is_empty() {
                                return true;
                            }
                        }
                        Value::Null => {
                            saw_container = true;
                        }
                        Value::Object(inner) => {
                            saw_container = true;
                            if !inner.is_empty() && has_records(v) {
                                return true;
                            }
                        }
                        _ => return true,
                    }
                }
            }
            if saw_container {
                return false;
            }
            !(obj.get("total").and_then(Value::as_u64) == Some(0)
                && obj.get("id").is_none()
                && obj.get("activityId").is_none())
        }
        _ => true,
    }
}

fn tag_status_kind(mut body: Value, kind: &'static str) -> Value {
    match &mut body {
        Value::Object(obj) => {
            obj.insert("kind".into(), json!(kind));
            body
        }
        _ => json!({ "kind": kind, "data": body }),
    }
}

fn apply_limit(mut body: Value, limit: Option<usize>) -> Value {
    let Some(lim) = limit else {
        return body;
    };
    const KEYS: &[&str] = &["runs", "studies", "activities", "jobs", "evidence", "items", "data"];
    match &mut body {
        Value::Array(arr) => arr.truncate(lim),
        Value::Object(obj) => {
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
        _ => {}
    }
    body
}

fn validate_dispatch_kind(raw: Option<&str>) -> std::result::Result<&'static str, String> {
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

fn validate_dispatch_id(raw: Option<&str>) -> std::result::Result<&str, String> {
    let id = raw.map(str::trim).filter(|s| !s.is_empty()).ok_or("id required for dispatch cancel")?;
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

fn positive_i64_field(name: &str, raw: Option<&Value>) -> std::result::Result<Option<i64>, String> {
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

fn validate_queue_class(raw: Option<&str>) -> std::result::Result<&'static str, String> {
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

fn validate_queue_target(raw: Option<&str>) -> std::result::Result<String, String> {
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

fn next_gpu_job_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = GPU_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("gpu-{ms}-{seq}")
}

#[derive(Debug, Clone, Default)]
struct AgentProvenance {
    agent_model: Option<String>,
    agent_harness: Option<String>,
    mcp_client: String,
    experiment_group: Option<String>,
}

fn env_non_empty(names: &[&str]) -> Option<String> {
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

fn resolve_provenance(args: &ResearchArgs, ctx: &Ctx) -> AgentProvenance {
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

fn stamp_provenance_obj(obj: &mut Map<String, Value>, prov: &AgentProvenance) {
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

fn next_run_id(prefix: &str, agent_model: Option<&str>) -> String {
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

fn prepare_start_payload(kind: &str, mut payload: Value, prov: &AgentProvenance) -> Value {
    match kind {
        "experiment" => {
            if let Some(obj) = payload.as_object_mut() {
                if let Some(arr) = obj.get_mut("experiments").and_then(Value::as_array_mut) {
                    for item in arr.iter_mut() {
                        if let Some(m) = item.as_object_mut() {
                            stamp_provenance_obj(m, prov);
                            if m.get("id").and_then(Value::as_str).map(str::trim).unwrap_or("").is_empty() {
                                let pfx = m.get("task").and_then(Value::as_str).unwrap_or("exp");
                                m.insert("id".into(), json!(next_run_id(pfx, prov.agent_model.as_deref())));
                            }
                        }
                    }
                    return payload;
                }
                if obj.contains_key("subject") || obj.contains_key("kind") {
                    stamp_provenance_obj(obj, prov);
                    if obj.get("id").and_then(Value::as_str).map(str::trim).unwrap_or("").is_empty() {
                        let pfx = obj.get("task").and_then(Value::as_str).unwrap_or("exp");
                        obj.insert("id".into(), json!(next_run_id(pfx, prov.agent_model.as_deref())));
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
                            if m.get("id").and_then(Value::as_str).map(str::trim).unwrap_or("").is_empty() {
                                let pfx = m.get("benchmark").and_then(Value::as_str).unwrap_or("run");
                                m.insert("id".into(), json!(next_run_id(pfx, prov.agent_model.as_deref())));
                            }
                        }
                    }
                    return payload;
                }
                if obj.contains_key("benchmark") {
                    stamp_provenance_obj(obj, prov);
                    if obj.get("id").and_then(Value::as_str).map(str::trim).unwrap_or("").is_empty() {
                        let pfx = obj.get("benchmark").and_then(Value::as_str).unwrap_or("run");
                        obj.insert("id".into(), json!(next_run_id(pfx, prov.agent_model.as_deref())));
                    }
                    return json!({ "runs": [payload] });
                }
            }
            payload
        }
    }
}

fn extract_run_id(resp: &Value, activity_id: &str) -> Option<String> {
    let items = resp
        .get("activities")
        .and_then(Value::as_array)
        .or_else(|| {
            resp.get("data")
                .and_then(|d| d.get("activities"))
                .and_then(Value::as_array)
        })
        .or_else(|| resp.as_array())?;

    for item in items {
        let matched = ["activityId", "activity_id", "id"]
            .iter()
            .filter_map(|k| item.get(*k).and_then(Value::as_str))
            .any(|v| v == activity_id);
        if matched {
            if let Some(run_id) = ["runId", "run_id"]
                .iter()
                .filter_map(|k| item.get(*k).and_then(Value::as_str))
                .map(str::trim)
                .find(|s| !s.is_empty())
            {
                return Some(run_id.to_string());
            }
        }
    }
    None
}

/// Resolve the requested mode to the one this door opens. Absent, `research` and
/// the retired `deep` all mean research; any other mode (`search`, `news`) is a
/// different depth with a different price, so it is refused rather than silently
/// answered here — `web_search` is that door.
fn mode(requested: Option<&str>) -> Result<&'static str, String> {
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
fn source(v: &Value) -> Value {
    let field = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
    json!({ "url": field("url"), "title": field("title"), "favicon": field("favicon") })
}

/// Fold the answer-engine stream into the one result a tool call returns.
///
/// The terminal `done` frame is authoritative — it carries the checked answer and
/// the sources it actually cites. The `text` deltas rebuild the same answer when
/// a stream ends without reaching `done`, so a truncated report is still an
/// answer rather than nothing; `status` frames are progress and retain nothing.
fn fold(events: &[Value]) -> Result<Value, String> {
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

fn filter_fleet_workers(body: Value, exclude_busy: bool, required_backend: Option<&str>) -> Value {
    let matches_worker = |w: &Value| -> bool {
        if exclude_busy && w.get("busy").and_then(Value::as_bool).unwrap_or(false) {
            return false;
        }
        if let Some(req) = required_backend {
            let has_backend = w
                .get("backends")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter().any(|b| {
                        b.as_str()
                            .is_some_and(|s| s.trim().eq_ignore_ascii_case(req))
                    })
                })
                .unwrap_or(false);
            if !has_backend {
                return false;
            }
        }
        true
    };
    match body {
        Value::Array(items) => Value::Array(items.into_iter().filter(matches_worker).collect()),
        Value::Object(mut obj) => {
            for key in ["workers", "machines", "items", "data"] {
                if let Some(Value::Array(items)) = obj.get_mut(key) {
                    items.retain(|w| matches_worker(w));
                    return Value::Object(obj);
                }
            }
            Value::Object(obj)
        }
        other => other,
    }
}

pub struct ResearchTool {
    api: HanzoApi,
}

impl ResearchTool {
    pub fn new() -> Self {
        Self {
            api: HanzoApi::from_env(),
        }
    }

    pub fn with_api(api: HanzoApi) -> Self {
        Self { api }
    }

    pub fn schema() -> Value {
        json!({
            "name": "research",
            "description": "Hanzo Science & Research tool (/v1/research evidence, managed dispatch, cross-agent provenance & correlation leaderboard, Model Zoo plane + /v1/workflow fleet GPU queue + /v1/ask deep cited synthesis): studies, runs, jobs, start, status (resolves run -> study -> job), ledger, artifacts, candidates, compare, correlate, queue, dispatch, cancel, and search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["studies", "runs", "jobs", "scientists", "start", "status", "ledger", "artifacts", "search", "candidates", "compare", "correlate", "queue", "dispatch", "cancel"],
                        "default": "search",
                        "description": "Research action: studies | runs | jobs (defaults to listing GPU jobs; aliases queue subactions) | scientists (group attempts by model, harness and trial, requires benchmark and study_id) | start | status (resolves run -> study -> job by id) | ledger | artifacts | search | candidates | compare | correlate (aliases: compare_agents, leaderboard) | queue | dispatch | cancel"
                    },
                    "subaction": {
                        "type": "string",
                        "description": "Sub-action for candidates (list, frontier, create, qualify, retract) or jobs/queue (ls/jobs [default], fleet/capacity, get/job, submit, priority, pause, resume, retry, cancel, drain, resume_worker, schedules, schedule [pass id to describe one])"
                    },
                    "query": { "type": "string", "description": "Question to research (action=search; alias: q)" },
                    "mode": {
                        "type": "string",
                        "enum": ["research", "deep"],
                        "default": "research",
                        "description": "Answer mode for action=search (research or retired deep)"
                    },
                    "id": { "type": "string", "description": "Study, experiment, run, candidate, or GPU job activity ID" },
                    "run_id": { "type": "string", "description": "Optional workflow runId override (status, artifacts, queue get/cancel/submit)" },
                    "benchmark": { "type": "string", "description": "Benchmark ID (filter runs/ledger/candidates/correlate or tag queue submit)" },
                    "system": { "type": "string", "description": "Filter runs/candidates by system under test" },
                    "study": { "type": "string", "description": "Filter runs/correlate by study ID" },
                    "completion": { "type": "string", "enum": ["complete", "partial", "inconsistent", "unknown"] },
                    "project": { "type": "string", "description": "Project sub-scope" },
                    "agent_model": { "type": "string", "description": "Agent model provenance (e.g. gpt6.3-astra, fable-5.2, zen7, antigravity). Auto-populated from HANZO_AGENT_MODEL / AGENT_MODEL when omitted on writes; also filters runs & correlate." },
                    "agent_harness": { "type": "string", "description": "Agent harness provenance (e.g. antigravity, claude-code, codex, hanzo-dev, gen). Auto-populated from HANZO_AGENT_HARNESS / AGENT_HARNESS when omitted on writes; also filters runs & correlate." },
                    "mcp_client": { "type": "string", "description": "MCP client identity (auto-populated from MCP initialize clientInfo or HANZO_MCP_CLIENT / hanzo-mcp@<ver>). Also filters runs & correlate." },
                    "experiment_group": { "type": "string", "description": "Head-to-head experiment group tying cross-agent runs together (auto-populated from HANZO_EXPERIMENT_GROUP when omitted on writes; also filters runs & correlate)." },
                    "baseline_model": { "type": "string", "description": "Baseline agent_model for delta/improvement calculation (action=correlate)" },
                    "baseline_harness": { "type": "string", "description": "Optional baseline agent_harness paired with baseline_model (action=correlate)" },
                    "metric": { "type": "string", "description": "Primary metric to aggregate & rank by (action=correlate)" },
                    "category": { "type": "string", "description": "Optional measure category filter (action=correlate)" },
                    "source": { "type": "string", "enum": ["all", "runs", "experiments"], "description": "Record source for action=correlate (default: all)" },
                    "family": { "type": "string", "description": "Model Zoo family filter (action=candidates)" },
                    "frontier": { "type": "boolean", "description": "Shorthand for subaction=frontier (action=candidates)" },
                    "baseline": { "type": "string", "description": "Baseline run ID for paired delta comparison (action=compare; alias: run_a)" },
                    "candidate": { "type": "string", "description": "Candidate run ID for paired delta comparison (action=compare; alias: run_b)" },
                    "run_a": { "type": "string", "description": "First run ID for comparison (action=compare)" },
                    "run_b": { "type": "string", "description": "Second run ID for comparison (action=compare)" },
                    "sha256": { "type": "string", "description": "Content-addressed artifact SHA-256 (artifacts)" },
                    "content_b64": { "type": "string", "description": "Base64-encoded artifact bytes to upload (artifacts)" },
                    "scientist": { "type":"object", "description":"Scientist identity, separate from system under test. Use the actual model and immutable revision when available. Unknown is excluded from model comparisons.",
                       "properties": {
                         "agent_id":{"type":"string"}, "reasoning_effort":{"type":"string"}, "model":{"type":"string"}, "model_revision":{"type":"string"},
                         "harness":{"type":"string"}, "harness_revision":{"type":"string"}, "protocol":{"type":"string"}, "trial":{"type":"string"}
                       }, "additionalProperties":false },
                    "kind": { "type": "string", "description": "Target kind for start/artifacts/queue submit/dispatch (study, experiment, run, snapshot, report, hanzod.run; or build, test, train, bench for action=dispatch)" },
                    "idempotency_key": { "type": "string", "description": "Optional Idempotency-Key header (and body field for action=dispatch) for mutating requests" },
                    "repo": { "type": "string", "description": "Repository slug or path for managed science dispatch (action=dispatch)" },
                    "ref": { "type": "string", "description": "Git ref (branch, tag, or commit SHA) for managed science dispatch (action=dispatch)" },
                    "experiment_id": { "type": "string", "description": "Optional experiment ID linked to a managed science dispatch job (action=dispatch)" },
                    "budget_micro_usd": { "type": "integer", "minimum": 1, "description": "Micro-USD spending cap enforced server-side for managed science dispatch (action=dispatch, e.g. 500000 for $0.50)" },
                    "timeout_seconds": { "type": "integer", "minimum": 1, "description": "Maximum execution duration in seconds for managed science dispatch (action=dispatch)" },
                    "target": { "type": "string", "description": "Target GPU node name or \"any\" (action=queue, subaction=submit -> queue:<target>.<class>)" },
                    "class": {
                        "type": "string",
                        "enum": ["p1", "p2", "p3", "p4"],
                        "default": "p2",
                        "description": "GPU queue priority class (action=queue, subaction=submit)"
                    },
                    "command": { "type": "string", "description": "Command to execute on the GPU worker (action=queue, subaction=submit)" },
                    "required_backend": { "type": "string", "description": "Required compute backend (e.g. cuda, rocm, metal, mlx) for queue submit or capacity/fleet filtering" },
                    "memory_gb": { "type": "integer", "minimum":1, "description": "Required whole GiB for hanzod.run" },
                    "exclude_busy": { "type": "boolean", "description": "Filter out currently busy workers when checking capacity (action=queue, subaction=capacity|fleet)" },
                    "disk_gb": { "type": "number", "description": "Minimum disk space requirement in GB (action=queue, subaction=submit)" },
                    "max_compute_seconds": { "type": "integer", "description": "Maximum compute duration in seconds (action=queue, subaction=submit)" },
                    "candidate_id": { "type": "string", "description": "Optional Model Zoo candidate specimen ID linked to a GPU job" },
                    "study_id": { "type": "string", "description": "Optional study ID linked to a GPU job" },
                    "sync_cloud": { "type": "boolean", "description": "Whether the GPU job should sync outputs/evidence to Hanzo Cloud" },
                    "reason": { "type": "string", "description": "Cancellation reason (action=queue, subaction=cancel)" },
                    "cursor": { "type": "string", "description": "Pagination cursor (action=jobs/queue, subaction=ls/fleet)" },
                    "page_size": { "type": "integer", "description": "Pagination page size (action=jobs/queue, subaction=ls/fleet)" },
                    "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of items to return (runs, studies, jobs/queue, ledger)" },
                    "body": { "type": "object", "description": "JSON payload for write actions (start, ledger, candidates create/qualify/retract, queue schedules/submit)" }
                }
            }
        })
    }

    async fn call_json(
        &self,
        action: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
        idempotency_key: Option<&str>,
    ) -> ToolResult {
        let mut headers: Vec<(&str, String)> = Vec::new();
        if let Some(key) = idempotency_key {
            if method != Method::GET {
                headers.push(("Idempotency-Key", key.to_string()));
            }
        }
        match self.api.call(method, path, body, &headers).await {
            Ok(answer) => ToolResult::ok(envelope_ok("research", action, answer.body)),
            Err(e) => refused("research", action, &e).unwrap_or_else(|| {
                ToolResult::ok(envelope_err("research", action, "UPSTREAM", e.to_string()))
            }),
        }
    }

    async fn execute_candidates(&self, args: &ResearchArgs) -> ToolResult {
        let sub = non_empty(&args.subaction)
            .map(str::to_lowercase)
            .unwrap_or_default();
        let idem = non_empty(&args.idempotency_key);

        let mut cparams: Vec<(&str, String)> = Vec::new();
        if let Some(v) = non_empty(&args.project) {
            cparams.push(("project", v.to_string()));
        }
        if let Some(v) = non_empty(&args.family) {
            cparams.push(("family", v.to_string()));
        }
        if let Some(v) = non_empty(&args.benchmark) {
            cparams.push(("benchmark", v.to_string()));
        }
        if let Some(v) = non_empty(&args.system) {
            cparams.push(("system", v.to_string()));
        }

        match sub.as_str() {
            "" | "ls" | "list" => {
                if sub.is_empty() && args.body.is_some() {
                    return self
                        .call_json("candidates", Method::POST, "/v1/research/candidates", args.body.clone(), idem)
                        .await;
                }
                if let Some(v) = non_empty(&args.id) {
                    cparams.push(("id", v.to_string()));
                }
                let base = if args.frontier == Some(true) {
                    "/v1/research/candidates/frontier"
                } else {
                    "/v1/research/candidates"
                };
                let path = with_query(base, &cparams);
                self.call_json("candidates", Method::GET, &path, None, None).await
            }

            "frontier" => {
                let path = with_query("/v1/research/candidates/frontier", &cparams);
                self.call_json("candidates", Method::GET, &path, None, None).await
            }

            "create" => {
                let Some(payload) = args.body.clone().filter(|v| v.is_object()) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        "candidates",
                        "INVALID_ARGS",
                        "body object required for candidates create",
                    ));
                };
                self.call_json("candidates", Method::POST, "/v1/research/candidates", Some(payload), idem)
                    .await
            }

            "propose" => {
                let payload = args.body.clone().unwrap_or_else(|| json!({}));
                self.call_json("candidates", Method::POST, "/v1/research/candidates", Some(payload), idem)
                    .await
            }

            "qualify" | "retract" => {
                let Some(id) = non_empty(&args.id) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        "candidates",
                        "INVALID_ARGS",
                        format!("id required for candidates {sub}"),
                    ));
                };
                let path = format!("/v1/research/candidates/{}/{sub}", encode_component(id));
                let payload = args.body.clone().unwrap_or_else(|| json!({}));
                self.call_json("candidates", Method::POST, &path, Some(payload), idem)
                    .await
            }

            other => ToolResult::ok(envelope_err(
                "research",
                "candidates",
                "INVALID_ARGS",
                format!(
                    "unknown candidates subaction {other:?}: must be one of: list, frontier, create, qualify, retract"
                ),
            )),
        }
    }

    async fn execute_correlate(&self, args: &ResearchArgs) -> ToolResult {
        let mut q: Vec<(&str, String)> = Vec::new();
        for (k, v) in [
            ("project", non_empty(&args.project)),
            ("experiment_group", non_empty(&args.experiment_group)),
            ("benchmark", non_empty(&args.benchmark)),
            ("study", non_empty(&args.study).or_else(|| non_empty(&args.study_id))),
            ("metric", non_empty(&args.metric)),
            ("category", non_empty(&args.category)),
            ("agent_model", non_empty(&args.agent_model)),
            ("agent_harness", non_empty(&args.agent_harness)),
            ("mcp_client", non_empty(&args.mcp_client)),
            ("completion", non_empty(&args.completion)),
            ("baseline_model", non_empty(&args.baseline_model)),
            ("baseline_harness", non_empty(&args.baseline_harness)),
            ("source", non_empty(&args.source)),
        ] {
            if let Some(val) = v {
                q.push((k, val.to_string()));
            }
        }
        let path = with_query("/v1/research/correlate", &q);
        self.call_json("correlate", Method::GET, &path, None, None)
            .await
    }

    async fn execute_compare(&self, args: &ResearchArgs) -> ToolResult {
        let a = non_empty(&args.baseline)
            .or_else(|| non_empty(&args.run_a))
            .or_else(|| non_empty(&args.a));
        let b = non_empty(&args.candidate)
            .or_else(|| non_empty(&args.run_b))
            .or_else(|| non_empty(&args.b));

        let (Some(a), Some(b)) = (a, b) else {
            return ToolResult::ok(envelope_err(
                "research",
                "compare",
                "INVALID_ARGS",
                "baseline/run_a and candidate/run_b required for compare",
            ));
        };

        let mut q = vec![("a", a.to_string()), ("b", b.to_string())];
        if let Some(p) = non_empty(&args.project) {
            q.push(("project", p.to_string()));
        }
        let path = with_query("/v1/research/compare", &q);
        self.call_json("compare", Method::GET, &path, None, None)
            .await
    }

    async fn execute_status(&self, args: &ResearchArgs) -> ToolResult {
        let Some(id) = non_empty(&args.id).or_else(|| non_empty(&args.run_id)) else {
            return ToolResult::ok(envelope_err("research", "status", "INVALID_ARGS", "id required"));
        };
        let mut q = vec![("id", id.to_string())];
        if let Some(p) = non_empty(&args.project) {
            q.push(("project", p.to_string()));
        }

        match self.api.get("/v1/research/runs", &q).await {
            Ok(b) if has_records(&b) => {
                return ToolResult::ok(envelope_ok("research", "status", tag_status_kind(b, "run")));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err("research", "status", "UPSTREAM", e.to_string()))
                });
            }
        }

        match self.api.get("/v1/research/studies", &q).await {
            Ok(b) if has_records(&b) => {
                return ToolResult::ok(envelope_ok("research", "status", tag_status_kind(b, "study")));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err("research", "status", "UPSTREAM", e.to_string()))
                });
            }
        }

        let explicit_run_id = non_empty(&args.id).and_then(|_| non_empty(&args.run_id));
        let run_id = match self.resolve_gpu_run_id(id, explicit_run_id).await {
            Ok(r) => r,
            Err(e) if is_not_found_err(&e) => id.to_string(),
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err("research", "status", "UPSTREAM", e.to_string()))
                });
            }
        };
        let job_path = format!(
            "{GPU_ACTIVITIES_PATH}/{}/{}",
            encode_component(id),
            encode_component(&run_id)
        );
        match self.api.call(Method::GET, &job_path, None, &[]).await {
            Ok(ans) if has_records(&ans.body) => {
                return ToolResult::ok(envelope_ok(
                    "research",
                    "status",
                    tag_status_kind(ans.body, "job"),
                ));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err("research", "status", "UPSTREAM", e.to_string()))
                });
            }
        }

        ToolResult::ok(envelope_err(
            "research",
            "status",
            "NOT_FOUND",
            format!("no run, study, or job found for id {id:?}"),
        ))
    }

    async fn resolve_gpu_run_id(&self, id: &str, explicit: Option<&str>) -> Result<String> {
        if let Some(run_id) = explicit {
            return Ok(run_id.to_string());
        }
        let ans = self
            .api
            .call(Method::GET, GPU_ACTIVITIES_PATH, None, &[])
            .await?;
        Ok(extract_run_id(&ans.body, id).unwrap_or_else(|| id.to_string()))
    }

    async fn execute_queue(
        &self,
        args: &ResearchArgs,
        prov: &AgentProvenance,
        action_label: &str,
    ) -> ToolResult {
        let sub = non_empty(&args.subaction)
            .map(str::to_lowercase)
            .unwrap_or_else(|| "ls".to_string());
        let idem = non_empty(&args.idempotency_key);
        let effective_limit = args.limit.or_else(|| args.page_size.map(|n| n as usize));

        let mut list_q: Vec<(&str, String)> = Vec::new();
        if let Some(c) = non_empty(&args.cursor) {
            list_q.push(("cursor", c.to_string()));
        }
        if let Some(ps) = args.page_size.or_else(|| args.limit.map(|l| l as u64)) {
            list_q.push(("pageSize", ps.to_string()));
        }

        match sub.as_str() {
            "ls" | "list" | "jobs" => {
                let path = with_query(GPU_ACTIVITIES_PATH, &list_q);
                match self.api.call(Method::GET, &path, None, &[]).await {
                    Ok(answer) => ToolResult::ok(envelope_ok(
                        "research",
                        action_label,
                        apply_limit(answer.body, effective_limit),
                    )),
                    Err(e) => refused("research", action_label, &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err("research", action_label, "UPSTREAM", e.to_string()))
                    }),
                }
            }

            "fleet" | "workers" | "capacity" => {
                let exclude_busy = args.exclude_busy.unwrap_or(false);
                let req_backend = non_empty(&args.required_backend).map(|b| b.to_ascii_uppercase());
                if !exclude_busy && req_backend.is_none() {
                    return self.call_json(action_label, Method::GET, FLEET_WORKERS_PATH, None, None).await;
                }
                match self.api.call(Method::GET, FLEET_WORKERS_PATH, None, &[]).await {
                    Ok(answer) => {
                        let filtered = filter_fleet_workers(answer.body, exclude_busy, req_backend.as_deref());
                        ToolResult::ok(envelope_ok("research", action_label, filtered))
                    }
                    Err(e) => refused("research", action_label, &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err("research", action_label, "UPSTREAM", e.to_string()))
                    }),
                }
            }

            "get" | "status" | "job" => {
                let Some(id) = non_empty(&args.id) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        action_label,
                        "INVALID_ARGS",
                        "id required for queue get",
                    ));
                };
                let run_id = match self.resolve_gpu_run_id(id, non_empty(&args.run_id)).await {
                    Ok(r) => r,
                    Err(e) => {
                        return refused("research", action_label, &e).unwrap_or_else(|| {
                            ToolResult::ok(envelope_err("research", action_label, "UPSTREAM", e.to_string()))
                        });
                    }
                };
                let path = format!(
                    "{GPU_ACTIVITIES_PATH}/{}/{}",
                    encode_component(id),
                    encode_component(&run_id)
                );
                self.call_json(action_label, Method::GET, &path, None, None).await
            }

            "cancel" => {
                let Some(id) = non_empty(&args.id) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        action_label,
                        "INVALID_ARGS",
                        "id required for queue cancel",
                    ));
                };
                let run_id = match self.resolve_gpu_run_id(id, non_empty(&args.run_id)).await {
                    Ok(r) => r,
                    Err(e) => {
                        return refused("research", action_label, &e).unwrap_or_else(|| {
                            ToolResult::ok(envelope_err("research", action_label, "UPSTREAM", e.to_string()))
                        });
                    }
                };
                let reason = non_empty(&args.reason)
                    .or_else(|| {
                        args.body
                            .as_ref()
                            .and_then(|b| b.get("reason"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("cancelled via mcp");
                let path = format!(
                    "{GPU_ACTIVITIES_PATH}/{}/{}/cancel",
                    encode_component(id),
                    encode_component(&run_id)
                );
                self.call_json(
                    action_label,
                    Method::POST,
                    &path,
                    Some(json!({ "reason": reason })),
                    idem,
                )
                .await
            }

            "priority" | "reprioritize" => {
                let Some(id) = non_empty(&args.id) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        "queue",
                        "INVALID_ARGS",
                        "id required for queue priority",
                    ));
                };
                let mut payload = args
                    .body
                    .as_ref()
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_else(Map::new);
                if let Some(run_id) = non_empty(&args.run_id) {
                    payload.entry("run".to_string()).or_insert_with(|| json!(run_id));
                }
                if let Some(cls) = non_empty(&args.class) {
                    payload.entry("tier".to_string()).or_insert_with(|| json!(cls));
                }
                let path = format!("/v1/compute/fleet/jobs/{}/priority", encode_component(id));
                self.call_json("queue", Method::POST, &path, Some(Value::Object(payload)), idem)
                    .await
            }

            "pause" | "resume" | "retry" => {
                let Some(id) = non_empty(&args.id) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        "queue",
                        "INVALID_ARGS",
                        format!("id required for queue {sub}"),
                    ));
                };
                let run_id = non_empty(&args.run_id).unwrap_or(id);
                let reason = args
                    .body
                    .as_ref()
                    .and_then(|b| b.get("reason"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("updated via mcp");
                let path = format!(
                    "/v1/compute/fleet/jobs/{}/{sub}",
                    encode_component(id)
                );
                self.call_json(
                    "queue",
                    Method::POST,
                    &path,
                    Some(json!({ "run": run_id, "reason": reason })),
                    idem,
                )
                .await
            }

            "drain" | "pause_worker" | "resume_worker" => {
                let Some(worker_id) = non_empty(&args.id).or_else(|| non_empty(&args.target)) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        "queue",
                        "INVALID_ARGS",
                        format!("id or target required for queue {sub}"),
                    ));
                };
                let verb = if sub == "resume_worker" { "resume" } else { "pause" };
                let reason = args
                    .body
                    .as_ref()
                    .and_then(|b| b.get("reason"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("updated via mcp");
                let path = format!(
                    "/v1/compute/fleet/workers/{}/{verb}",
                    encode_component(worker_id)
                );
                self.call_json(
                    "queue",
                    Method::POST,
                    &path,
                    Some(json!({ "reason": reason })),
                    idem,
                )
                .await
            }

            "submit" | "enqueue" => {
                let class = match validate_queue_class(args.class.as_deref()) {
                    Ok(c) => c,
                    Err(msg) => {
                        return ToolResult::ok(envelope_err("research", action_label, "INVALID_ARGS", msg));
                    }
                };
                let target = match validate_queue_target(args.target.as_deref()) {
                    Ok(t) => t,
                    Err(msg) => {
                        return ToolResult::ok(envelope_err("research", action_label, "INVALID_ARGS", msg));
                    }
                };
                let command = non_empty(&args.command).or_else(|| {
                    args.body
                        .as_ref()
                        .and_then(|b| b.get("command"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
                let Some(command) = command else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        action_label,
                        "INVALID_ARGS",
                        "command required for queue submit",
                    ));
                };
                if let Some(secs) = args.max_compute_seconds {
                    if secs <= 0 {
                        return ToolResult::ok(envelope_err(
                            "research",
                            action_label,
                            "INVALID_ARGS",
                            "max_compute_seconds must be > 0",
                        ));
                    }
                }
                if let Some(mem) = args.memory_gb {
                    if mem <= 0.0 || !mem.is_finite() {
                        return ToolResult::ok(envelope_err(
                            "research",
                            action_label,
                            "INVALID_ARGS",
                            "memory_gb must be > 0",
                        ));
                    }
                }
                if let Some(disk) = args.disk_gb {
                    if disk <= 0.0 || !disk.is_finite() {
                        return ToolResult::ok(envelope_err(
                            "research",
                            action_label,
                            "INVALID_ARGS",
                            "disk_gb must be > 0",
                        ));
                    }
                }

                let activity_id = non_empty(&args.id)
                    .map(str::to_string)
                    .unwrap_or_else(next_gpu_job_id);
                let run_id = non_empty(&args.run_id)
                    .map(str::to_string)
                    .unwrap_or_else(|| activity_id.clone());
                let task_queue = format!("queue:{target}.{class}");
                let activity_type = non_empty(&args.kind).unwrap_or("hanzod.run");

                let mut input = args
                    .body
                    .as_ref()
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_else(Map::new);
                input.insert("command".into(), json!(command));
                input.insert("class".into(), json!(class));
                input.insert("target".into(), json!(target));
                if let Some(v) = non_empty(&args.required_backend) {
                    input.insert("required_backend".into(), json!(v));
                }
                if let Some(v) = args.memory_gb {
                    input.insert("memory_gb".into(), json!(v));
                }
                if let Some(v) = args.disk_gb {
                    input.insert("disk_gb".into(), json!(v));
                }
                if let Some(v) = args.max_compute_seconds {
                    input.insert("max_compute_seconds".into(), json!(v));
                }
                if let Some(v) = non_empty(&args.candidate_id) {
                    input.insert("candidate_id".into(), json!(v));
                }
                if let Some(v) = non_empty(&args.study_id) {
                    input.insert("study_id".into(), json!(v));
                }
                if let Some(v) = non_empty(&args.benchmark) {
                    input.insert("benchmark".into(), json!(v));
                }
                if let Some(v) = args.sync_cloud {
                    input.insert("sync_cloud".into(), json!(v));
                }
                if let Some(v) = non_empty(&args.project) {
                    input.insert("project".into(), json!(v));
                }
                stamp_provenance_obj(&mut input, prov);

                if let Some(system) = non_empty(&args.system) {
                    input.insert("system".into(), json!(system));
                }
                if let Err(e) = science::prepare_job(&mut input, activity_type, args.scientist.as_ref()) {
                    return ToolResult::ok(envelope_err("research", action_label, "INVALID_ARGS", e));
                }
                let mut payload = Map::new();
                payload.insert("activityId".into(), json!(activity_id));
                payload.insert("runId".into(), json!(run_id));
                payload.insert("activityType".into(), json!({ "name": activity_type }));
                payload.insert("taskQueue".into(), json!(task_queue));
                payload.insert("input".into(), Value::Object(input));
                if let Some(secs) = args.max_compute_seconds {
                    payload.insert("startToCloseTimeout".into(), json!(format!("{secs}s")));
                }

                self.call_json(
                    action_label,
                    Method::POST,
                    GPU_ACTIVITIES_PATH,
                    Some(Value::Object(payload)),
                    idem,
                )
                .await
            }

            "schedules" | "schedule" => {
                if let Some(payload) = args.body.clone() {
                    self.call_json(action_label, Method::POST, GPU_SCHEDULES_PATH, Some(payload), idem)
                        .await
                } else if let Some(id) = non_empty(&args.id) {
                    let path = format!("{GPU_SCHEDULES_PATH}/{}", encode_component(id));
                    self.call_json("queue", Method::GET, &path, None, None).await
                } else {
                    self.call_json(action_label, Method::GET, GPU_SCHEDULES_PATH, None, None)
                        .await
                }
            }

            other => ToolResult::ok(envelope_err(
                "research",
                action_label,
                "INVALID_ARGS",
                format!(
                    "unknown queue subaction {other:?}: must be one of: ls, jobs, fleet, capacity, get, job, submit, cancel, schedules, schedule"
                ),
            )),
        }
    }

    async fn execute_dispatch(&self, args: &ResearchArgs) -> ToolResult {
        if let Some(sub) = non_empty(&args.subaction) {
            if sub.eq_ignore_ascii_case("cancel") {
                return self.execute_dispatch_cancel(args, "dispatch").await;
            }
            if !sub.eq_ignore_ascii_case("submit") && !sub.eq_ignore_ascii_case("run") {
                return ToolResult::ok(envelope_err(
                    "research",
                    "dispatch",
                    "INVALID_ARGS",
                    format!("unknown dispatch subaction {sub:?}: must be one of: submit, cancel"),
                ));
            }
        }

        let body_str = |key: &str| -> Option<&str> {
            args.body
                .as_ref()
                .and_then(|b| b.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };

        let kind = match validate_dispatch_kind(non_empty(&args.kind).or_else(|| body_str("kind"))) {
            Ok(k) => k,
            Err(msg) => {
                return ToolResult::ok(envelope_err("research", "dispatch", "INVALID_ARGS", msg));
            }
        };
        let Some(command) = non_empty(&args.command).or_else(|| body_str("command")) else {
            return ToolResult::ok(envelope_err(
                "research",
                "dispatch",
                "INVALID_ARGS",
                "command required for dispatch",
            ));
        };

        let raw_budget = args
            .budget_micro_usd
            .as_ref()
            .or_else(|| args.body.as_ref().and_then(|b| b.get("budget_micro_usd")));
        let budget_micro_usd = match positive_i64_field("budget_micro_usd", raw_budget) {
            Ok(v) => v,
            Err(msg) => {
                return ToolResult::ok(envelope_err("research", "dispatch", "INVALID_ARGS", msg));
            }
        };

        let raw_timeout = args
            .timeout_seconds
            .as_ref()
            .or_else(|| args.body.as_ref().and_then(|b| b.get("timeout_seconds")));
        let timeout_seconds = match positive_i64_field("timeout_seconds", raw_timeout) {
            Ok(v) => v,
            Err(msg) => {
                return ToolResult::ok(envelope_err("research", "dispatch", "INVALID_ARGS", msg));
            }
        };

        let repo = non_empty(&args.repo).or_else(|| body_str("repo"));
        let git_ref = non_empty(&args.git_ref).or_else(|| body_str("ref"));
        let study_id = non_empty(&args.study_id)
            .or_else(|| non_empty(&args.study))
            .or_else(|| body_str("study_id"));
        let experiment_id = non_empty(&args.experiment_id).or_else(|| body_str("experiment_id"));
        let idem = non_empty(&args.idempotency_key).or_else(|| body_str("idempotency_key"));

        let mut payload = args
            .body
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(Map::new);
        payload.insert("kind".into(), json!(kind));
        payload.insert("command".into(), json!(command));
        if let Some(v) = repo {
            payload.insert("repo".into(), json!(v));
        }
        if let Some(v) = git_ref {
            payload.insert("ref".into(), json!(v));
        }
        if let Some(v) = study_id {
            payload.insert("study_id".into(), json!(v));
        }
        if let Some(v) = experiment_id {
            payload.insert("experiment_id".into(), json!(v));
        }
        if let Some(v) = budget_micro_usd {
            payload.insert("budget_micro_usd".into(), json!(v));
        }
        if let Some(v) = timeout_seconds {
            payload.insert("timeout_seconds".into(), json!(v));
        }
        if let Some(v) = idem {
            payload.insert("idempotency_key".into(), json!(v));
        }

        self.call_json(
            "dispatch",
            Method::POST,
            RESEARCH_DISPATCH_PATH,
            Some(Value::Object(payload)),
            idem,
        )
        .await
    }

    async fn execute_dispatch_cancel(&self, args: &ResearchArgs, action_label: &str) -> ToolResult {
        let id = match validate_dispatch_id(non_empty(&args.id).or_else(|| non_empty(&args.run_id)))
        {
            Ok(id) => id,
            Err(msg) => {
                return ToolResult::ok(envelope_err(
                    "research",
                    action_label,
                    "INVALID_ARGS",
                    msg,
                ));
            }
        };

        let mut body = Map::new();
        let reason = non_empty(&args.reason).or_else(|| {
            args.body
                .as_ref()
                .and_then(|b| b.get("reason"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
        if let Some(r) = reason {
            body.insert("reason".into(), json!(r));
        }
        let path = format!("{RESEARCH_DISPATCH_PATH}/{}/cancel", encode_component(id));
        self.call_json(
            action_label,
            Method::POST,
            &path,
            Some(Value::Object(body)),
            non_empty(&args.idempotency_key),
        )
        .await
    }
}

impl Default for ResearchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for ResearchTool {
    fn name(&self) -> &str {
        "research"
    }
    fn description(&self) -> &str {
        "Hanzo Science & Research (/v1/research studies, runs, ledger, artifacts, candidates, compare, cross-agent correlate + /v1/workflow fleet GPU queue + /v1/ask deep cited search)"
    }
    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }
    async fn execute(&self, params: Value) -> Result<ToolResult> {
        self.execute_with(params, &Ctx::default()).await
    }
    async fn execute_with(&self, params: Value, ctx: &Ctx) -> Result<ToolResult> {
        let args: ResearchArgs = match serde_json::from_value(params.clone()) {
            Ok(a) => a,
            Err(e) => return Ok(ToolResult::ok(envelope_err("research","parse","INVALID_ARGS",e.to_string()))),
        };
        let action = args
            .action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("search")
            .to_lowercase();

        if let Err(msg) = self.api.require_key() {
            return Ok(ToolResult::ok(envelope_err(
                "research",
                &action,
                "NO_API_KEY",
                msg,
            )));
        }

        if args.limit == Some(0) {
            return Ok(ToolResult::ok(envelope_err(
                "research",
                &action,
                "INVALID_ARGS",
                "limit must be >= 1",
            )));
        }

        let prov = resolve_provenance(&args, ctx);

        let mut qparams: Vec<(&str, String)> = Vec::new();
        if let Some(v) = non_empty(&args.id) {
            qparams.push(("id", v.to_string()));
        }
        if let Some(v) = non_empty(&args.benchmark) {
            qparams.push(("benchmark", v.to_string()));
        }
        if let Some(v) = non_empty(&args.system) {
            qparams.push(("system", v.to_string()));
        }
        if let Some(v) = non_empty(&args.study).or_else(|| non_empty(&args.study_id)) {
            qparams.push(("study", v.to_string()));
        }
        if let Some(v) = non_empty(&args.completion) {
            qparams.push(("completion", v.to_string()));
        }
        if let Some(v) = non_empty(&args.project) {
            qparams.push(("project", v.to_string()));
        }
        if let Some(v) = non_empty(&args.agent_model) {
            qparams.push(("agent_model", v.to_string()));
        }
        if let Some(v) = non_empty(&args.agent_harness) {
            qparams.push(("agent_harness", v.to_string()));
        }
        if let Some(v) = non_empty(&args.mcp_client) {
            qparams.push(("mcp_client", v.to_string()));
        }
        if let Some(v) = non_empty(&args.experiment_group) {
            qparams.push(("experiment_group", v.to_string()));
        }

        match action.as_str() {
            "studies" => {
                let mut q = qparams.clone();
                if let Some(lim) = args.limit {
                    q.push(("limit", lim.to_string()));
                }
                Ok(match self.api.get("/v1/research/studies", &q).await {
                    Ok(b) => ToolResult::ok(envelope_ok("research", "studies", apply_limit(b, args.limit))),
                    Err(e) => refused("research", "studies", &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err("research", "studies", "UPSTREAM", e.to_string()))
                    }),
                })
            }

            "scientists" => {
                let (Some(study),Some(benchmark)) = (non_empty(&args.study_id),non_empty(&args.benchmark)) else {
                    return Ok(ToolResult::ok(envelope_err("research","scientists","INVALID_ARGS","study_id and benchmark required")));
                };
                let mut query = vec![("benchmark",benchmark.to_owned())];
                if let Some(project)=non_empty(&args.project){query.push(("project",project.to_owned()));}
                let path = with_query("/v1/research/runs", &query);
                Ok(match self.api.call(Method::GET,&path,None,&[]).await {
                    Ok(a) => match science::report(&a.body,study,benchmark) {
                        Ok(v) => ToolResult::ok(envelope_ok("research","scientists",v)),
                        Err(e) => ToolResult::ok(envelope_err("research","scientists","INCOMPLETE",e)),
                    },
                    Err(e) => ToolResult::ok(envelope_err("research","scientists","UPSTREAM",e.to_string())),
                })
            }
            "runs" => {
                let mut q = qparams.clone();
                if let Some(lim) = args.limit {
                    q.push(("limit", lim.to_string()));
                }
                let path = with_query("/v1/research/runs", &q);
                Ok(match self.api.call(Method::GET, &path, None, &[]).await {
                    Ok(answer) => ToolResult::ok(envelope_ok(
                        "research",
                        "runs",
                        apply_limit(answer.body, args.limit),
                    )),
                    Err(e) => refused("research", "runs", &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err("research", "runs", "UPSTREAM", e.to_string()))
                    }),
                })
            }

            "status" => Ok(self.execute_status(&args).await),

            "start" => {
                let kind = args.kind.as_deref().unwrap_or("run");
                let endpoint = match kind {
                    "study" => "/v1/research/studies",
                    "experiment" => "/v1/research/experiments",
                    _ => "/v1/research/runs",
                };
                let raw_payload = args.body.clone().unwrap_or_else(|| params.clone());
                let payload = match science::record(endpoint, prepare_start_payload(kind, raw_payload, &prov), args.scientist.as_ref()) {
                    Ok(v) => v,
                    Err(e) => return Ok(ToolResult::ok(envelope_err("research","start","INVALID_ARGS",e))),
                };
                Ok(self.call_json("start", Method::POST, endpoint, Some(payload), non_empty(&args.idempotency_key)).await)
            }

            "ledger" => {
                if let Some(payload) = args.body {
                    Ok(match self.api.post("/v1/research/evidence", payload).await {
                        Ok(b) => ToolResult::ok(envelope_ok("research", "ledger", b)),
                        Err(e) => ToolResult::ok(envelope_err("research", "ledger", "UPSTREAM", e.to_string())),
                    })
                } else {
                    let mut q = qparams.clone();
                    if let Some(lim) = args.limit {
                        q.push(("limit", lim.to_string()));
                    }
                    Ok(match self.api.get("/v1/research/evidence", &q).await {
                        Ok(b) => ToolResult::ok(envelope_ok("research", "ledger", apply_limit(b, args.limit))),
                        Err(e) => refused("research", "ledger", &e).unwrap_or_else(|| {
                            ToolResult::ok(envelope_err("research", "ledger", "UPSTREAM", e.to_string()))
                        }),
                    })
                }
            }

            "artifacts" => {
                if let Some(b64) = args.content_b64.filter(|s| !s.is_empty()) {
                    let payload = json!({
                        "content": b64,
                        "kind": args.kind.unwrap_or_else(|| "report".into()),
                        "run_id": args.run_id.or(args.id).unwrap_or_else(|| "standalone".into()),
                    });
                    Ok(match self.api.post("/v1/research/artifacts", payload).await {
                        Ok(b) => ToolResult::ok(envelope_ok("research", "artifacts", b)),
                        Err(e) => ToolResult::ok(envelope_err("research", "artifacts", "UPSTREAM", e.to_string())),
                    })
                } else if let Some(sha) = args.sha256.filter(|s| !s.is_empty()) {
                    let path = format!("/v1/research/artifacts/{sha}");
                    Ok(match self.api.get(&path, &[]).await {
                        Ok(b) => ToolResult::ok(envelope_ok("research", "artifacts", b)),
                        Err(e) => ToolResult::ok(envelope_err("research", "artifacts", "UPSTREAM", e.to_string())),
                    })
                } else {
                    Ok(match self.api.get("/v1/research/artifacts", &qparams).await {
                        Ok(b) => ToolResult::ok(envelope_ok("research", "artifacts", b)),
                        Err(e) => ToolResult::ok(envelope_err("research", "artifacts", "UPSTREAM", e.to_string())),
                    })
                }
            }

            "candidates" => Ok(self.execute_candidates(&args).await),

            "compare" => Ok(self.execute_compare(&args).await),

            "correlate" | "compare_agents" | "leaderboard" => Ok(self.execute_correlate(&args).await),

            "queue" => Ok(self.execute_queue(&args, &prov, "queue").await),

            "jobs" => Ok(self.execute_queue(&args, &prov, "jobs").await),

            "dispatch" => Ok(self.execute_dispatch(&args).await),

            "cancel" => Ok(self.execute_dispatch_cancel(&args, "cancel").await),

            "search" => {
                let query = match args.query.filter(|q| !q.trim().is_empty()) {
                    Some(q) => q,
                    None => return Ok(ToolResult::ok(envelope_err("research", RESEARCH, "INVALID_ARGS", "query required"))),
                };
                let mode = match mode(args.mode.as_deref()) {
                    Ok(m) => m,
                    Err(e) => return Ok(ToolResult::ok(envelope_err("research", RESEARCH, "INVALID_ARGS", e))),
                };
                let body = json!({ "q": query, "mode": mode });
                Ok(match self.api.events("/v1/ask", body).await {
                    Ok(events) => match fold(&events) {
                        Ok(mut data) => {
                            data["query"] = json!(query);
                            ToolResult::ok(envelope_ok("research", RESEARCH, data))
                        }
                        Err(e) => ToolResult::ok(envelope_err("research", RESEARCH, "UPSTREAM", e)),
                    },
                    Err(e) => ToolResult::ok(envelope_err("research", RESEARCH, "UPSTREAM", e.to_string())),
                })
            }

            _ => Ok(ToolResult::ok(envelope_err(
                "research",
                &action,
                "INVALID_ARGS",
                "action must be one of: studies, runs, jobs, scientists, start, status, ledger, artifacts, search, candidates, compare, correlate, queue, dispatch, cancel",
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_shape() {
        assert_eq!(WebSearchTool::schema()["name"], "web_search");
        assert_eq!(
            WebSearchTool::schema()["inputSchema"]["required"][0],
            "query"
        );
        assert_eq!(WebReadTool::schema()["name"], "web_read");
        assert_eq!(WebReadTool::schema()["inputSchema"]["required"][0], "url");
        assert_eq!(ResearchTool::schema()["name"], "research");
        assert_eq!(
            ResearchTool::schema()["inputSchema"]["properties"]["mode"]["default"],
            "research"
        );
        assert_eq!(
            ResearchTool::schema()["inputSchema"]["properties"]["action"]["default"],
            "search"
        );
    }

    #[test]
    fn names_are_stable() {
        assert_eq!(WebSearchTool::new().name(), "web_search");
        assert_eq!(WebReadTool::new().name(), "web_read");
        assert_eq!(ResearchTool::new().name(), "research");
    }

    #[test]
    fn websearch_accepts_q_alias() {
        let a: WebSearchArgs = serde_json::from_value(json!({ "q": "hello" })).unwrap();
        assert_eq!(a.query.as_deref(), Some("hello"));
    }

    #[test]
    fn research_accepts_q_alias_and_its_retired_mode_name() {
        let a: ResearchArgs =
            serde_json::from_value(json!({ "q": "hello", "mode": "DEEP " })).unwrap();
        assert_eq!(a.query.as_deref(), Some("hello"));
        assert_eq!(mode(a.mode.as_deref()).unwrap(), "research");
        assert_eq!(mode(None).unwrap(), "research");
        assert!(
            mode(Some("search")).is_err(),
            "a fast answer is web_search's door, not this one"
        );
    }

    /// The exact stream the server writes for one answer (cloud `apps/answer`),
    /// terminated by the `[DONE]` sentinel that is NOT an event.
    fn answer_stream() -> String {
        let src = json!({
            "url": "https://a.com/x", "title": "A", "snippet": "alpha",
            "engine": "bing", "favicon": "https://f/a"
        });
        [
            json!({ "type": "status", "stage": "planning", "detail": "3 topics" }),
            json!({ "type": "sources", "sources": [src] }),
            json!({ "type": "status", "stage": "answering" }),
            json!({ "type": "text", "delta": "Grounded " }),
            json!({ "type": "text", "delta": "answer" }),
            json!({ "type": "follow_ups", "questions": ["More?", "Why?"] }),
            json!({ "type": "done", "answer": "Grounded answer", "sources": [src] }),
        ]
        .iter()
        .map(|e| format!("data: {e}\n\n"))
        .collect::<String>()
            + "data: [DONE]\n\n"
    }

    #[test]
    fn folds_the_ask_stream_into_a_cited_answer() {
        let data = fold(&crate::hanzo_api::frames(&answer_stream())).unwrap();
        assert_eq!(data["answer"], "Grounded answer");
        assert_eq!(data["mode"], "research");
        assert_eq!(data["complete"], true);
        assert_eq!(data["follow_ups"], json!(["More?", "Why?"]));
        // A source is exactly what a citation needs — url, title, favicon.
        assert_eq!(
            data["sources"],
            json!([{ "url": "https://a.com/x", "title": "A", "favicon": "https://f/a" }])
        );
    }

    #[test]
    fn a_truncated_stream_still_answers_from_its_deltas() {
        let body = "data: {\"type\":\"text\",\"delta\":\"half an \"}\n\n\
                    data: {\"type\":\"text\",\"delta\":\"answer\"}\n\n";
        let data = fold(&crate::hanzo_api::frames(body)).unwrap();
        assert_eq!(data["answer"], "half an answer");
        assert_eq!(data["complete"], false);
    }

    #[test]
    fn an_error_frame_and_an_empty_stream_are_failures() {
        let body = "data: {\"type\":\"error\",\"error\":\"401 sign in\"}\n\ndata: [DONE]\n\n";
        assert_eq!(
            fold(&crate::hanzo_api::frames(body)).unwrap_err(),
            "401 sign in"
        );
        assert!(fold(&[]).is_err(), "no frames is no answer");
    }

    /// Live end-to-end via the registry. Run: `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_research_via_registry() {
        let registry = crate::ToolRegistry::with_defaults();
        let out = registry
            .execute(
                "research",
                json!({ "q": "what is the hanzo answer engine" }),
            )
            .await
            .unwrap();
        assert_eq!(
            out.content["ok"], true,
            "research envelope: {}",
            out.content
        );
        let answer = out.content["data"]["answer"].as_str().unwrap_or_default();
        assert!(!answer.is_empty(), "expected a report");
        println!(
            "research: {} chars over {} sources",
            answer.len(),
            out.content["data"]["sources"]
                .as_array()
                .map_or(0, Vec::len)
        );
    }

    /// Live end-to-end via the registry. Run: `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_web_search_via_registry() {
        let registry = crate::ToolRegistry::with_defaults();
        let out = registry
            .execute("web_search", json!({ "q": "hanzo ai" }))
            .await
            .unwrap();
        assert_eq!(
            out.content["ok"], true,
            "web_search envelope: {}",
            out.content
        );
        let results = out.content["data"]["results"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(!results.is_empty(), "expected web results");
        println!("web_search returned {} results", results.len());
    }
}
