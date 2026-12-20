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

use super::queue_view::{self, Filter};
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
const MAX_LIST_PAGES: usize = 50;
const LIST_PAGE_SIZE: u64 = 200;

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
    artifact_format: Option<String>,
    content_b64: Option<String>,
    git_sha: Option<String>,
    kind: Option<String>,
    idempotency_key: Option<String>,
    scientist: Option<Value>,
    // Unified fleet GPU queue parameters (action=queue)
    target: Option<String>,
    class: Option<String>,
    command: Option<String>,
    required_backend: Option<String>,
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
    artifact_paths: Option<Value>,
    reason: Option<String>,
    status: Option<String>,
    queue: Option<String>,
    namespace: Option<String>,
    since: Option<String>,
    limit: Option<i64>,
    cursor: Option<String>,
    #[serde(alias = "pageSize")]
    page_size: Option<u64>,
    full: Option<bool>,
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

fn validate_limit(limit: Option<i64>) -> std::result::Result<Option<usize>, String> {
    match limit {
        None => Ok(None),
        Some(n) if n > 0 => Ok(Some(n as usize)),
        Some(_) => Err("limit must be a positive whole number".into()),
    }
}

fn apply_limit(body: &mut Value, limit: Option<usize>) {
    let Some(lim) = limit else {
        return;
    };
    match body {
        Value::Array(arr) => arr.truncate(lim),
        Value::Object(map) => {
            for key in [
                "data",
                "studies",
                "runs",
                "evidence",
                "activities",
                "jobs",
                "items",
                "workers",
                "machines",
            ] {
                if let Some(Value::Array(arr)) = map.get_mut(key) {
                    arr.truncate(lim);
                    break;
                }
            }
        }
        _ => {}
    }
}

fn has_rows(v: &Value) -> bool {
    match v {
        Value::Array(arr) => !arr.is_empty(),
        Value::Object(map) => {
            for key in ["data", "runs", "studies", "activities", "jobs"] {
                if let Some(val) = map.get(key) {
                    return match val {
                        Value::Array(arr) => !arr.is_empty(),
                        Value::Object(o) => !o.is_empty(),
                        Value::Null => false,
                        _ => true,
                    };
                }
            }
            if let Some(t) = map.get("total").and_then(Value::as_u64) {
                return t > 0;
            }
            map.get("id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
        }
        _ => false,
    }
}

fn validate_namespace(raw: Option<&str>) -> std::result::Result<String, String> {
    let ns = raw.map(str::trim).unwrap_or("");
    if ns.is_empty() {
        return Ok("gpu-jobs".to_string());
    }
    let clean = ns
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !ns.chars().all(|c| c == '.');
    if clean {
        Ok(ns.to_string())
    } else {
        Err(format!("invalid namespace {ns:?}"))
    }
}

fn activities_path(ns: &str) -> String {
    format!("/v1/workflow/namespaces/{}/activities", encode_component(ns))
}

fn summarize_study_runs(runs_body: &Value, cap: usize) -> Value {
    let rows: &[Value] = runs_body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| runs_body.get("runs").and_then(Value::as_array))
        .or_else(|| runs_body.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let total = runs_body
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(rows.len() as u64);
    let mut by_completion = Map::new();
    for r in rows {
        let key = r
            .get("completion")
            .or_else(|| r.get("status"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown");
        let next = by_completion
            .get(key)
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        by_completion.insert(key.to_string(), json!(next));
    }
    let sample: Vec<Value> = rows
        .iter()
        .take(cap)
        .map(|r| {
            let mut m = Map::new();
            for k in ["id", "benchmark", "system", "completion", "status", "ended"] {
                if let Some(v) = r.get(k).filter(|v| !v.is_null()) {
                    m.insert(k.to_string(), v.clone());
                }
            }
            Value::Object(m)
        })
        .collect();
    json!({
        "total": total,
        "by_completion": Value::Object(by_completion),
        "sample": sample,
    })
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
            "description": "Hanzo Science & Research tool (/v1/research evidence, managed dispatch, cross-agent provenance & correlation leaderboard, Model Zoo plane + /v1/workflow fleet GPU queue + /v1/ask deep cited synthesis): studies, runs, machines, jobs, start, status, ledger, artifacts, candidates, compare, correlate, queue, dispatch, cancel, and search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["studies", "runs", "machines", "jobs", "scientists", "start", "status", "ledger", "artifacts", "search", "candidates", "compare", "correlate", "queue", "dispatch", "cancel"],
                        "default": "search",
                        "description": "Research action: studies (alias: study) | runs (alias: run) | machines (alias: machine) | jobs (alias: job) | scientists (group attempts by model, harness and trial, requires benchmark and study_id) | start | status | ledger | artifacts | search | candidates | compare | correlate (aliases: compare_agents, leaderboard) | queue | dispatch | cancel"
                    },
                    "subaction": {
                        "type": "string",
                        "description": "Sub-action for candidates (list, frontier, create, qualify, retract) or queue (ls, fleet, get, submit, cancel, schedules, schedule)"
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
                    "artifact_format": { "type": "string", "enum": ["auto", "receipt", "base64"], "description": "Verify downloaded bytes first. auto returns JSON when possible or base64 otherwise. receipt returns only digest and byte size. base64 preserves exact bytes, including JSON whitespace." },
                    "content_b64": { "type": "string", "description": "Private report bytes in base64, up to 16 MiB decoded. The receipt must match sha256 if supplied." },
                    "git_sha": { "type": "string", "description": "Full producing commit ID for an artifact upload" },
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
                    "required_backend": { "type": "string", "description": "Required compute backend (e.g. cuda, rocm, metal, mlx) for queue submit" },
                    "memory_gb": { "type": "integer", "minimum":1, "description": "Required whole GiB for hanzod.run" },
                    "disk_gb": { "type": "number", "description": "Minimum disk space requirement in GB (action=queue, subaction=submit)" },
                    "max_compute_seconds": { "type": "integer", "description": "Maximum compute duration in seconds (action=queue, subaction=submit)" },
                    "candidate_id": { "type": "string", "description": "Optional Model Zoo candidate specimen ID linked to a GPU job" },
                    "study_id": { "type": "string", "description": "Optional study ID linked to a GPU job" },
                    "sync_cloud": { "type": "boolean", "description": "Whether the GPU job should sync outputs/evidence to Hanzo Cloud" },
                    "reason": { "type": "string", "description": "Cancellation reason (action=queue, subaction=cancel)" },
                    "artifact_paths": { "type": "array", "items": { "type": "string" }, "maxItems": 16, "description": "Workspace-relative files the job leaves, uploaded as artifacts of the run: at most 16, no leading /, no .. (action=queue, subaction=submit)" },
                    "status": { "type": "string", "description": "Only this state: scheduled | started | completed | failed | canceled (action=queue, subaction=ls)" },
                    "queue": { "type": "string", "description": "Only this queue, e.g. queue:host-a.p3 (action=queue, subaction=ls)" },
                    "namespace": { "type": "string", "description": "Workflow namespace for GPU job activities (default: gpu-jobs; used by status fallback and action=jobs)" },
                    "since": { "type": "string", "description": "For queue ls, a duration (30m, 2h, 7d) or start date. For artifacts, Unix seconds as a string." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of rows to return (enforced on studies, runs, jobs, ledger, machines, artifacts, and queue ls; forwarded as query param and sliced client-side)" },
                    "full": { "type": "boolean", "description": "Return the complete raw activity, input and result included, instead of the summary (action=queue, subaction=get)" },
                    "cursor": { "type": "string", "description": "Return the server's raw page {activities,nextCursor} from this cursor (action=queue, subaction=ls)" },
                    "page_size": { "type": "integer", "description": "Return the server's raw page of this size {activities,nextCursor}; without cursor or page_size ls returns the compact view (action=queue, subaction=ls)" },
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

    /// Every record of a namespace, following `nextCursor` until it repeats or ends,
    /// and whether the page cap cut the listing short with a cursor still pending.
    async fn list_all(&self, path: &str) -> Result<(Vec<Value>, bool)> {
        self.list_all_with_query(path, &[]).await
    }

    async fn list_all_with_query(
        &self,
        path: &str,
        extra_query: &[(&str, String)],
    ) -> Result<(Vec<Value>, bool)> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut pending = false;
        for _ in 0..MAX_LIST_PAGES {
            let mut q: Vec<(&str, String)> = vec![("pageSize", LIST_PAGE_SIZE.to_string())];
            for (k, v) in extra_query {
                q.push((k, v.clone()));
            }
            if let Some(c) = &cursor {
                q.push(("cursor", c.clone()));
            }
            let page = self.api.call(Method::GET, &with_query(path, &q), None, &[]).await?.body;
            out.extend(queue_view::entries(&page));
            match queue_view::next_cursor(&page) {
                Some(next) if seen.insert(next.clone()) => {
                    cursor = Some(next);
                    pending = true;
                }
                _ => {
                    pending = false;
                    break;
                }
            }
        }
        Ok((out, pending))
    }

    /// The server's own page, untouched, when the caller named a `cursor` or `page_size`.
    fn raw_page_query(args: &ResearchArgs) -> Option<Vec<(&'static str, String)>> {
        let mut q: Vec<(&'static str, String)> = Vec::new();
        if let Some(c) = non_empty(&args.cursor) {
            q.push(("cursor", c.to_string()));
        }
        if let Some(ps) = args.page_size {
            q.push(("pageSize", ps.to_string()));
        }
        (!q.is_empty()).then_some(q)
    }

    /// Call `{activities}/{id}/{runId}{tail}`. The run id is the caller's, else the
    /// activity id; on a 404 the job is looked up by either id and the call retried.
    async fn on_job(
        &self,
        method: Method,
        id: &str,
        explicit_run: Option<&str>,
        tail: &str,
        body: Option<Value>,
        headers: &[(&str, String)],
    ) -> Result<Value> {
        self.on_job_in(GPU_ACTIVITIES_PATH, method, id, explicit_run, tail, body, headers)
            .await
    }

    async fn on_job_in(
        &self,
        base_path: &str,
        method: Method,
        id: &str,
        explicit_run: Option<&str>,
        tail: &str,
        body: Option<Value>,
        headers: &[(&str, String)],
    ) -> Result<Value> {
        let at = |wf: &str, run: &str| {
            format!(
                "{base_path}/{}/{}{tail}",
                encode_component(wf),
                encode_component(run)
            )
        };
        let first = self
            .api
            .call(method.clone(), &at(id, explicit_run.unwrap_or(id)), body.clone(), headers)
            .await;
        match first {
            Ok(a) => Ok(a.body),
            Err(e) if explicit_run.is_none() && e.to_string().starts_with("404") => {
                let (acts, truncated) = self.list_all(base_path).await?;
                let (wf, run) = queue_view::resolve_run(&acts, id).ok_or_else(|| {
                    if truncated {
                        anyhow::anyhow!(
                            "job {id} not found in the first {} records; the listing is truncated, so it may exist",
                            acts.len()
                        )
                    } else {
                        anyhow::anyhow!("job {id} not found")
                    }
                })?;
                if wf == id && run == id {
                    return Err(e);
                }
                Ok(self.api.call(method, &at(&wf, &run), body, headers).await?.body)
            }
            Err(e) => Err(e),
        }
    }

    async fn execute_status(&self, args: &ResearchArgs) -> ToolResult {
        let Some(id) = non_empty(&args.id).or_else(|| non_empty(&args.run_id)) else {
            return ToolResult::ok(envelope_err("research", "status", "INVALID_ARGS", "id required"));
        };
        let mut q = vec![("id", id.to_string())];
        if let Some(p) = non_empty(&args.project) {
            q.push(("project", p.to_string()));
        }

        // 1. Check runs first.
        match self.api.call(Method::GET, &with_query("/v1/research/runs", &q), None, &[]).await {
            Ok(ans) if has_rows(&ans.body) => {
                let mut body = ans.body;
                if let Some(obj) = body.as_object_mut() {
                    obj.entry("kind").or_insert_with(|| json!("run"));
                }
                return ToolResult::ok(envelope_ok("research", "status", body));
            }
            Ok(_) => {}
            Err(e) => {
                if let Some(r) = refused("research", "status", &e) {
                    return r;
                }
                if !e.to_string().starts_with("404") {
                    return ToolResult::ok(envelope_err("research", "status", "UPSTREAM", e.to_string()));
                }
            }
        }

        // 2. Fall back to studies (and attach a compact runs summary if available).
        match self.api.call(Method::GET, &with_query("/v1/research/studies", &q), None, &[]).await {
            Ok(ans) if has_rows(&ans.body) => {
                let mut body = match ans.body {
                    Value::Object(mut obj) => {
                        obj.insert("kind".into(), json!("study"));
                        Value::Object(obj)
                    }
                    other => json!({ "kind": "study", "data": other }),
                };
                let mut rq = vec![("study", id.to_string())];
                if let Some(p) = non_empty(&args.project) {
                    rq.push(("project", p.to_string()));
                }
                if let Ok(runs_ans) = self
                    .api
                    .call(Method::GET, &with_query("/v1/research/runs", &rq), None, &[])
                    .await
                {
                    let cap = args
                        .limit
                        .filter(|&n| n > 0)
                        .map(|n| n as usize)
                        .unwrap_or(10);
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("runs_summary".into(), summarize_study_runs(&runs_ans.body, cap));
                    }
                }
                return ToolResult::ok(envelope_ok("research", "status", body));
            }
            Ok(_) => {}
            Err(e) => {
                if let Some(r) = refused("research", "status", &e) {
                    return r;
                }
            }
        }

        // 3. Fall back to workflow activities for a matching job ID.
        let ns = match validate_namespace(non_empty(&args.namespace)) {
            Ok(ns) => ns,
            Err(msg) => return ToolResult::ok(envelope_err("research", "status", "INVALID_ARGS", msg)),
        };
        let act_path = activities_path(&ns);
        match self
            .on_job_in(&act_path, Method::GET, id, non_empty(&args.run_id), "", None, &[])
            .await
        {
            Ok(act) => {
                let mut out = if args.full == Some(true) {
                    act
                } else {
                    queue_view::summary(&act, chrono::Utc::now(), false)
                };
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("kind".into(), json!("job"));
                }
                return ToolResult::ok(envelope_ok("research", "status", out));
            }
            Err(e) => {
                if let Some(r) = refused("research", "status", &e) {
                    return r;
                }
            }
        }

        ToolResult::ok(envelope_ok(
            "research",
            "status",
            json!({
                "id": id,
                "found": false,
                "total": 0,
                "data": [],
                "checked": ["runs", "studies", "jobs"],
            }),
        ))
    }

    async fn execute_jobs(&self, args: &ResearchArgs, prov: &AgentProvenance) -> ToolResult {
        if non_empty(&args.subaction).is_some() {
            return self.execute_queue(args, prov).await;
        }
        let ns = match validate_namespace(non_empty(&args.namespace)) {
            Ok(ns) => ns,
            Err(msg) => return ToolResult::ok(envelope_err("research", "jobs", "INVALID_ARGS", msg)),
        };
        let act_path = activities_path(&ns);
        let upstream = |e: anyhow::Error| {
            refused("research", "jobs", &e)
                .unwrap_or_else(|| ToolResult::ok(envelope_err("research", "jobs", "UPSTREAM", e.to_string())))
        };

        if let Some(id) = non_empty(&args.id) {
            return match self
                .on_job_in(&act_path, Method::GET, id, non_empty(&args.run_id), "", None, &[])
                .await
            {
                Ok(act) => ToolResult::ok(envelope_ok(
                    "research",
                    "jobs",
                    if args.full == Some(true) {
                        act
                    } else {
                        queue_view::summary(&act, chrono::Utc::now(), false)
                    },
                )),
                Err(e) => upstream(e),
            };
        }

        let lim = match validate_limit(args.limit) {
            Ok(l) => l,
            Err(msg) => return ToolResult::ok(envelope_err("research", "jobs", "INVALID_ARGS", msg)),
        };

        if let Some(mut rq) = Self::raw_page_query(args) {
            if let Some(n) = lim {
                rq.push(("limit", n.to_string()));
            }
            let path = with_query(&act_path, &rq);
            return match self.api.call(Method::GET, &path, None, &[]).await {
                Ok(mut ans) => {
                    apply_limit(&mut ans.body, lim);
                    ToolResult::ok(envelope_ok("research", "jobs", ans.body))
                }
                Err(e) => upstream(e),
            };
        }

        let now = chrono::Utc::now();
        let since = match non_empty(&args.since).map(|s| queue_view::parse_since(s, now)) {
            Some(Ok(t)) => Some(t),
            Some(Err(msg)) => {
                return ToolResult::ok(envelope_err("research", "jobs", "INVALID_ARGS", msg))
            }
            None => None,
        };
        let mut extra: Vec<(&str, String)> = Vec::new();
        if let Some(n) = lim {
            extra.push(("limit", n.to_string()));
        }
        let (acts, truncated) = match self.list_all_with_query(&act_path, &extra).await {
            Ok(a) => a,
            Err(e) => return upstream(e),
        };
        let filter = Filter {
            status: non_empty(&args.status).map(String::from),
            study: non_empty(&args.study_id)
                .or_else(|| non_empty(&args.study))
                .map(String::from),
            queue: non_empty(&args.queue).map(String::from),
            target: non_empty(&args.target).map(String::from),
            since,
        };
        let rows = queue_view::select(&acts, &filter, lim.unwrap_or(20));
        let jobs: Vec<Value> = rows.iter().map(|r| queue_view::summary(r, now, false)).collect();
        ToolResult::ok(envelope_ok(
            "research",
            "jobs",
            json!({ "fetched": acts.len(), "truncated": truncated, "shown": jobs.len(), "jobs": jobs }),
        ))
    }

    async fn execute_queue(&self, args: &ResearchArgs, prov: &AgentProvenance) -> ToolResult {
        let sub = non_empty(&args.subaction)
            .map(str::to_lowercase)
            .unwrap_or_else(|| "ls".to_string());
        let idem = non_empty(&args.idempotency_key);

        let upstream = |e: anyhow::Error| {
            refused("research", "queue", &e)
                .unwrap_or_else(|| ToolResult::ok(envelope_err("research", "queue", "UPSTREAM", e.to_string())))
        };
        let invalid = |msg: String| ToolResult::ok(envelope_err("research", "queue", "INVALID_ARGS", msg));

        match sub.as_str() {
            "ls" | "list" if Self::raw_page_query(args).is_some() => {
                let path = with_query(GPU_ACTIVITIES_PATH, &Self::raw_page_query(args).unwrap_or_default());
                self.call_json("queue", Method::GET, &path, None, None).await
            }

            // The fleet is the workers endpoint's own answer, never a paged activity list.
            "fleet" | "workers" => {
                self.call_json("queue", Method::GET, FLEET_WORKERS_PATH, None, None).await
            }

            "ls" | "list" => {
                let limit = args.limit.unwrap_or(20);
                if limit <= 0 {
                    return invalid("limit must be a positive whole number".into());
                }
                let now = chrono::Utc::now();
                let since = match non_empty(&args.since).map(|s| queue_view::parse_since(s, now)) {
                    Some(Ok(t)) => Some(t),
                    Some(Err(msg)) => return invalid(msg),
                    None => None,
                };
                let (acts, truncated) = match self.list_all(GPU_ACTIVITIES_PATH).await {
                    Ok(a) => a,
                    Err(e) => return upstream(e),
                };
                let filter = Filter {
                    status: non_empty(&args.status).map(String::from),
                    study: non_empty(&args.study_id).or_else(|| non_empty(&args.study)).map(String::from),
                    queue: non_empty(&args.queue).map(String::from),
                    target: non_empty(&args.target).map(String::from),
                    since,
                };
                let rows = queue_view::select(&acts, &filter, limit as usize);
                let jobs: Vec<Value> = rows.iter().map(|r| queue_view::summary(r, now, false)).collect();
                ToolResult::ok(envelope_ok(
                    "research",
                    "queue",
                    json!({ "fetched": acts.len(), "truncated": truncated, "shown": jobs.len(), "jobs": jobs }),
                ))
            }

            "get" | "status" => {
                let Some(id) = non_empty(&args.id) else {
                    return invalid("id required for queue get".into());
                };
                match self.on_job(Method::GET, id, non_empty(&args.run_id), "", None, &[]).await {
                    Ok(act) => ToolResult::ok(envelope_ok(
                        "research",
                        "queue",
                        if args.full == Some(true) {
                            act
                        } else {
                            queue_view::summary(&act, chrono::Utc::now(), false)
                        },
                    )),
                    Err(e) => upstream(e),
                }
            }

            "cancel" => {
                let Some(id) = non_empty(&args.id) else {
                    return invalid("id required for queue cancel".into());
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
                let mut headers: Vec<(&str, String)> = Vec::new();
                if let Some(k) = idem {
                    headers.push(("Idempotency-Key", k.to_string()));
                }
                match self
                    .on_job(
                        Method::POST,
                        id,
                        non_empty(&args.run_id),
                        "/cancel",
                        Some(json!({ "reason": reason })),
                        &headers,
                    )
                    .await
                {
                    Ok(body) => ToolResult::ok(envelope_ok("research", "queue", body)),
                    Err(e) => upstream(e),
                }
            }

            "submit" | "enqueue" => {
                let class = match validate_queue_class(args.class.as_deref()) {
                    Ok(c) => c,
                    Err(msg) => {
                        return ToolResult::ok(envelope_err("research", "queue", "INVALID_ARGS", msg));
                    }
                };
                let target = match validate_queue_target(args.target.as_deref()) {
                    Ok(t) => t,
                    Err(msg) => {
                        return ToolResult::ok(envelope_err("research", "queue", "INVALID_ARGS", msg));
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
                        "queue",
                        "INVALID_ARGS",
                        "command required for queue submit",
                    ));
                };
                if let Some(secs) = args.max_compute_seconds {
                    if secs <= 0 {
                        return ToolResult::ok(envelope_err(
                            "research",
                            "queue",
                            "INVALID_ARGS",
                            "max_compute_seconds must be > 0",
                        ));
                    }
                }
                if let Some(mem) = args.memory_gb {
                    if mem <= 0.0 || !mem.is_finite() {
                        return ToolResult::ok(envelope_err(
                            "research",
                            "queue",
                            "INVALID_ARGS",
                            "memory_gb must be > 0",
                        ));
                    }
                }
                if let Some(disk) = args.disk_gb {
                    if disk <= 0.0 || !disk.is_finite() {
                        return ToolResult::ok(envelope_err(
                            "research",
                            "queue",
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
                if let Some(raw) = &args.artifact_paths {
                    match queue_view::artifact_paths(raw) {
                        Ok(paths) if !paths.is_empty() => {
                            input.insert("artifact_paths".into(), json!(paths));
                        }
                        Ok(_) => {}
                        Err(msg) => {
                            return ToolResult::ok(envelope_err("research", "queue", "INVALID_ARGS", msg));
                        }
                    }
                }
                if let Some(v) = non_empty(&args.project) {
                    input.insert("project".into(), json!(v));
                }
                stamp_provenance_obj(&mut input, prov);

                if let Some(system) = non_empty(&args.system) {
                    input.insert("system".into(), json!(system));
                }
                if let Err(e) = science::prepare_job(&mut input, activity_type, args.scientist.as_ref()) {
                    return ToolResult::ok(envelope_err("research","queue","INVALID_ARGS",e));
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
                    "queue",
                    Method::POST,
                    GPU_ACTIVITIES_PATH,
                    Some(Value::Object(payload)),
                    idem,
                )
                .await
            }

            "schedules" | "schedule" => {
                if let Some(payload) = args.body.clone() {
                    self.call_json("queue", Method::POST, GPU_SCHEDULES_PATH, Some(payload), idem)
                        .await
                } else {
                    self.call_json("queue", Method::GET, GPU_SCHEDULES_PATH, None, None)
                        .await
                }
            }

            other => ToolResult::ok(envelope_err(
                "research",
                "queue",
                "INVALID_ARGS",
                format!(
                    "unknown queue subaction {other:?}: must be one of: ls, fleet, get, submit, cancel, schedules, schedule"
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
            "studies" | "study" => {
                let lim = match validate_limit(args.limit) {
                    Ok(l) => l,
                    Err(msg) => {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            "studies",
                            "INVALID_ARGS",
                            msg,
                        )))
                    }
                };
                if let Some(n) = lim {
                    qparams.push(("limit", n.to_string()));
                }
                let path = with_query("/v1/research/studies", &qparams);
                Ok(match self.api.call(Method::GET, &path, None, &[]).await {
                    Ok(mut ans) => {
                        apply_limit(&mut ans.body, lim);
                        ToolResult::ok(envelope_ok("research", "studies", ans.body))
                    }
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

            "runs" | "run" => {
                let lim = match validate_limit(args.limit) {
                    Ok(l) => l,
                    Err(msg) => {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            "runs",
                            "INVALID_ARGS",
                            msg,
                        )))
                    }
                };
                if let Some(n) = lim {
                    qparams.push(("limit", n.to_string()));
                }
                let path = with_query("/v1/research/runs", &qparams);
                Ok(match self.api.call(Method::GET, &path, None, &[]).await {
                    Ok(mut ans) => {
                        apply_limit(&mut ans.body, lim);
                        ToolResult::ok(envelope_ok("research", "runs", ans.body))
                    }
                    Err(e) => refused("research", "runs", &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err("research", "runs", "UPSTREAM", e.to_string()))
                    }),
                })
            }

            "machines" | "machine" => {
                let lim = match validate_limit(args.limit) {
                    Ok(l) => l,
                    Err(msg) => {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            "machines",
                            "INVALID_ARGS",
                            msg,
                        )))
                    }
                };
                let mut mq: Vec<(&str, String)> = Vec::new();
                if let Some(n) = lim {
                    mq.push(("limit", n.to_string()));
                }
                let path = with_query(FLEET_WORKERS_PATH, &mq);
                Ok(match self.api.call(Method::GET, &path, None, &[]).await {
                    Ok(mut ans) => {
                        apply_limit(&mut ans.body, lim);
                        ToolResult::ok(envelope_ok("research", "machines", ans.body))
                    }
                    Err(e) => refused("research", "machines", &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err("research", "machines", "UPSTREAM", e.to_string()))
                    }),
                })
            }

            "jobs" | "job" => Ok(self.execute_jobs(&args, &prov).await),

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
                    let lim = match validate_limit(args.limit) {
                        Ok(l) => l,
                        Err(msg) => {
                            return Ok(ToolResult::ok(envelope_err(
                                "research",
                                "ledger",
                                "INVALID_ARGS",
                                msg,
                            )))
                        }
                    };
                    if let Some(n) = lim {
                        qparams.push(("limit", n.to_string()));
                    }
                    let path = with_query("/v1/research/evidence", &qparams);
                    Ok(match self.api.call(Method::GET, &path, None, &[]).await {
                        Ok(mut ans) => {
                            apply_limit(&mut ans.body, lim);
                            ToolResult::ok(envelope_ok("research", "ledger", ans.body))
                        }
                        Err(e) => refused("research", "ledger", &e).unwrap_or_else(|| {
                            ToolResult::ok(envelope_err("research", "ledger", "UPSTREAM", e.to_string()))
                        }),
                    })
                }
            }

            "artifacts" => {
                if let Some(b64) = args.content_b64 {
                    let run = args.run_id.as_deref().or(args.id.as_deref()).unwrap_or("standalone");
                    Ok(match self.api.write_research_artifact(b64, args.kind.as_deref().unwrap_or("report"),
                        run, args.sha256.as_deref(), args.project.as_deref(), args.git_sha.as_deref()).await {
                        Ok(b) => ToolResult::ok(envelope_ok("research", "artifacts", b)),
                        Err(e) => ToolResult::ok(envelope_err("research", "artifacts", "UPSTREAM", e.to_string())),
                    })
                } else if let Some(sha) = args.sha256.filter(|s| !s.is_empty()) {
                    let format = args.artifact_format.as_deref().unwrap_or("auto");
                    Ok(match self.api.research_artifact(&sha, format, args.project.as_deref()).await {
                        Ok(b) => ToolResult::ok(envelope_ok("research", "artifacts", b)),
                        Err(e) => ToolResult::ok(envelope_err("research", "artifacts", "UPSTREAM", e.to_string())),
                    })
                } else {
                    // The diary uses ?run= rather than the runs endpoint's ?id=.
                    // Never attribute unrelated rows from an unfiltered default page.
                    let run = non_empty(&args.run_id).or_else(|| non_empty(&args.id));
                    let project = non_empty(&args.project);
                    let mut filter = Vec::new();
                    if let Some(id) = run {
                        filter.push(("run", id.to_owned()));
                    }
                    if let Some(id) = project {
                        filter.push(("project", id.to_owned()));
                    }
                    if let Some(unix) = non_empty(&args.since) {
                        if unix.parse::<u64>().map_or(true, |n| n > i64::MAX as u64) {
                            return Ok(ToolResult::ok(envelope_err("research", "artifacts", "INVALID_ARGS",
                                "artifact since expects Unix seconds")));
                        }
                        filter.push(("since", unix.to_owned()));
                    }
                    if args.limit.is_some_and(|n| n < 1) {
                        return Ok(ToolResult::ok(envelope_err("research", "artifacts", "INVALID_ARGS",
                            "artifact limit must be positive")));
                    }
                    let mut reply = match self.api.get("/v1/research/artifacts", &filter).await {
                        Ok(reply) => reply,
                        Err(e) => return Ok(ToolResult::ok(envelope_err("research", "artifacts", "UPSTREAM", e.to_string()))),
                    };
                    let Some(rows) = reply.get_mut("data").and_then(Value::as_array_mut) else {
                        return Ok(ToolResult::ok(envelope_err("research", "artifacts", "UPSTREAM",
                            "invalid artifact listing")));
                    };
                    if rows.iter().any(|row|
                        run.is_some_and(|id| row["run_id"] != id) ||
                        project.is_some_and(|id| row["project"] != id)) {
                        return Ok(ToolResult::ok(envelope_err("research", "artifacts", "UPSTREAM",
                            "artifact listing crossed requested scope")));
                    }
                    if let Some(limit) = args.limit {
                        rows.truncate(limit as usize);
                    }
                    Ok(ToolResult::ok(envelope_ok("research", "artifacts", reply)))
                }
            }

            "candidates" => Ok(self.execute_candidates(&args).await),

            "compare" => Ok(self.execute_compare(&args).await),

            "correlate" | "compare_agents" | "leaderboard" => Ok(self.execute_correlate(&args).await),

            "queue" => Ok(self.execute_queue(&args, &prov).await),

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
                "action must be one of: studies, runs, machines, jobs, start, status, ledger, artifacts, search, candidates, compare, correlate, queue, dispatch, cancel",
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

    /// A local server answering every request with `reply(path)`; it records the paths.
    async fn serve_paths(
        reply: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = text.split_whitespace().nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(path.clone());
                let (status, body) = reply(&path);
                let body = body.to_string();
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
            }
        });
        (base, seen)
    }

    fn queue_tool(base: &str) -> ResearchTool {
        ResearchTool::with_api(crate::hanzo_api::HanzoApi::with(base.to_string(), Some("sk-test".into()), None, None))
    }

    #[tokio::test]
    async fn artifact_diary_exact_filter_and_limit() {
        let (base, seen) = serve_paths(|_| (200, json!({"total":2,"data":[
            {"run_id":"a/b","project":"one"},{"run_id":"a/b","project":"one"}
        ]}))).await;
        let reply = queue_tool(&base).execute(json!({"action":"artifacts","run_id":"a/b",
            "project":"one","since":"123","limit":1})).await.unwrap().content;
        assert_eq!(reply["ok"],true);
        assert_eq!(reply["data"]["total"],2);
        assert_eq!(reply["data"]["data"].as_array().unwrap().len(),1);
        let path = &seen.lock().unwrap()[0];
        assert!(path.contains("run=a%2Fb") && path.contains("project=one") && path.contains("since=123"));
    }

    #[tokio::test]
    async fn artifact_diary_refuses_unscoped_upstream_data() {
        let (base, _) = serve_paths(|_| (200,json!({"data":[{"run_id":"elsewhere","project":"them"}]}))).await;
        for mut filter in [json!({"run_id":"mine"}), json!({"project":"us"}),
                           json!({"since":"x"}),json!({"limit":-2})] {
            filter["action"]=json!("artifacts");
            let reply=queue_tool(&base).execute(filter).await.unwrap().content;
            assert_eq!(reply["ok"],false);
            assert!(!reply.to_string().contains("elsewhere"));
        }
    }

    // Synthetic bytes only. A successful response can still be the wrong receipt.
    async fn proof_server(
        status: u16,
        answer: Value,
    ) -> (ResearchTool, tokio::task::JoinHandle<(String, Value)>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tool = queue_tool(&format!("http://{}", listener.local_addr().unwrap()));
        let task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            while !buf.ends_with(b"\r\n\r\n") {
                assert!(buf.len() < 8192);
                buf.push(sock.read_u8().await.unwrap());
            }
            let h = String::from_utf8(buf).unwrap().to_ascii_lowercase();
            let n = h
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .unwrap_or("0");
            let mut payload = vec![0; n.parse().unwrap()];
            sock.read_exact(&mut payload).await.unwrap();
            let body = answer.to_string();
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
            (h, serde_json::from_slice(&payload).unwrap_or(Value::Null))
        });
        (tool, task)
    }

    #[tokio::test]
    async fn artifact_scoped_upload_enforces_receipt_and_suppresses_echo() {
        use sha2::{Digest, Sha256};
        let hash = format!("{:x}", Sha256::digest(b"abc"));
        let rev = "c".repeat(40);
        let address = format!("sha256:{hash}");
        let (tool, request) = proof_server(
            201,
            json!({"sha256":hash,"ref":address,
            "content":"sensitive","created":false,"rolled_up":true}),
        )
        .await;
        let out = tool
            .execute(
                json!({"action":"artifacts","content_b64":"YWJj","kind":"report",
            "run_id":"one","project":"ours","git_sha":rev,
            "sha256":format!("sha256:{}",hash.to_uppercase())}),
            )
            .await
            .unwrap()
            .content;
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["data"]["verified"], true);
        assert_eq!(out["data"]["sha256"], hash);
        assert_eq!(out["data"]["size"], 3);
        assert_eq!(out["data"]["created"], false);
        assert!(!out.to_string().contains("sensitive"));
        let (header, body) = request.await.unwrap();
        assert!(header.starts_with("post /v1/research/artifacts "));
        assert!(header.contains("x-project-id: ours\r\n"));
        assert_eq!(
            body,
            json!({"content":"YWJj","kind":"report","visibility":"private",
            "git_sha":rev,"sha256":hash,"run_id":"one"})
        );

        let (read, request) = proof_server(404, json!({})).await;
        let resp = read
            .execute(json!({"action":"artifacts","sha256":hash,"project":"ours"}))
            .await
            .unwrap();
        assert_eq!(resp.content["ok"], false);
        let (header, _) = request.await.unwrap();
        assert!(header.starts_with("get /v1/research/artifacts/"));
        assert!(header.contains("x-project-id: ours\r\n"));
    }

    #[tokio::test]
    async fn artifact_upload_rejects_missing_wrong_or_public_receipts() {
        use sha2::{Digest, Sha256};
        let h = format!("{:x}", Sha256::digest(b"abc"));
        let a = format!("sha256:{h}");
        for (status, body) in [
            (200, json!({"ok":true})),
            (200, json!({"sha256":h,"ref":"sha256:bad"})),
            (200, json!({"sha256":h,"ref":a,"project":"somebody"})),
            (200, json!({"sha256":h,"ref":a,"content_sha256":"bad"})),
            (200, json!({"sha256":h,"ref":a,"visibility":"public"})),
            (200, json!({"sha256":h,"ref":a,"ok":false})),
            (500, json!({"sha256":h,"ref":a,"error":"sensitive"})),
        ] {
            let (tool, request) = proof_server(status, body).await;
            let out = tool
                .execute(json!({"action":"artifacts","content_b64":"YWJj","project":"ours"}))
                .await
                .unwrap()
                .content;
            assert_eq!(out["ok"], false, "{out}");
            assert!(!out.to_string().contains("sensitive"));
            request.await.unwrap();
        }
    }

    #[tokio::test]
    async fn artifact_upload_validates_before_network() {
        let tool = queue_tool("http://127.0.0.1:1");
        for (mut args, expected) in [
            (json!({"content_b64":""}), "base64"),
            (json!({"content_b64":"!!"}), "base64"),
            (
                json!({"content_b64":"YWJj","sha256":"0".repeat(64)}),
                "digest",
            ),
            (
                json!({"content_b64":"YWJj","project":"bad\nname"}),
                "project",
            ),
            (json!({"content_b64":"YWJj","git_sha":"nonsense"}), "commit"),
        ] {
            args["action"] = json!("artifacts");
            let out = tool.execute(args).await.unwrap().content;
            assert_eq!(out["ok"], false);
            assert!(out.to_string().contains(expected), "{out}");
        }
    }

    async fn artifact_reply(status: u16, body: &[u8], len: Option<usize>) -> ResearchTool {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let t = queue_tool(&format!("http://{}", listener.local_addr().unwrap()));
        let body = body.to_vec();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                assert!(header.len() < 8192);
                header.push(sock.read_u8().await.unwrap());
            }
            let request = String::from_utf8(header).unwrap();
            assert!(request.starts_with("GET /v1/research/artifacts/"));
            assert!(request.to_ascii_lowercase().contains("authorization: bearer sk-test"));
            let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                len.unwrap_or(body.len()));
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
        });
        t
    }

    #[tokio::test]
    async fn artifact_binary_and_line_oriented_bytes_roundtrip() {
        use sha2::{Digest, Sha256};
        use base64::{engine::general_purpose::STANDARD, Engine};
        for bytes in [b"{\"a\":1}\n{\"b\":2}\n".as_slice(), b"\0\xff\x01", b"execution.log\n"] {
            let tool = artifact_reply(200, bytes, None).await;
            let sha = format!("{:x}", Sha256::digest(bytes));
            let answer = tool.execute(json!({"action":"artifacts","sha256":format!("sha256:{sha}")}))
                .await.unwrap().content;
            assert_eq!(answer["ok"], true, "{answer}");
            assert_eq!(answer["data"]["sha256"], sha);
            assert_eq!(answer["data"]["size"], bytes.len());
            assert_eq!(answer["data"]["content_b64"], STANDARD.encode(bytes));
        }
    }

    #[tokio::test]
    async fn artifact_preserves_json_compatibility_and_offers_receipt_or_exact_bytes() {
        use sha2::{Digest, Sha256};
        let bytes = b"{ \"status\": \"error\", \"item\": 17 }\n";
        let sha = format!("{:X}", Sha256::digest(bytes));
        for mode in ["auto", "base64", "receipt"] {
            let tool = artifact_reply(200, bytes, None).await;
            let answer = tool.execute(json!({"action":"artifacts","sha256":sha,"artifact_format":mode}))
                .await.unwrap().content;
            assert_eq!(answer["ok"], true, "{answer}");
            let d = &answer["data"];
            if mode == "auto" {
                assert_eq!(d["item"], 17);
            } else {
                assert_eq!(d["sha256"], sha.to_ascii_lowercase());
                assert_eq!(d["size"], bytes.len());
                assert_eq!(d.get("content_b64").is_some(), mode == "base64");
            }
        }
    }

    #[tokio::test]
    async fn artifact_validation_rejects_paths_errors_and_wrong_bytes_without_disclosure() {
        let sha = "0".repeat(64);
        let (base, seen) = serve_paths(|_| (404, json!({}))).await;
        let t = queue_tool(&base);
        for args in [json!({"sha256":"../../models"}), json!({"sha256":sha,"artifact_format":"raw"})] {
            let mut arg = args;
            arg["action"] = json!("artifacts");
            assert_eq!(t.execute(arg).await.unwrap().content["ok"], false);
        }
        assert!(seen.lock().unwrap().is_empty());
        for (status, len) in [(200,None),(206,None),(401,None),(404,None),(200,Some(16*1024*1024+1))] {
            let tool = artifact_reply(status, b"do-not-leak", len).await;
            let answer = tool.execute(json!({"action":"artifacts","sha256":sha})).await.unwrap().content;
            assert_eq!(answer["ok"], false);
            assert!(!answer.to_string().contains("do-not-leak"));
        }
    }

    fn record(id: &str) -> Value {
        json!({
            "execution": {"workflowId": id, "runId": id},
            "status": "ACTIVITY_TASK_STATE_COMPLETED",
            "taskQueue": "queue:host-a.p3",
            "startTime": "2026-12-01T00:00:00Z",
            "input": {"command": "run-it", "study_id": "st-1"},
            "result": {"exit_code": 0},
        })
    }

    #[tokio::test]
    async fn a_cursor_or_page_size_returns_the_servers_raw_page_and_full_returns_the_raw_record() {
        let (base, seen) = serve_paths(|path| {
            if path.contains("/activities/") {
                (200, record("job-1"))
            } else {
                (200, json!({"activities": [record("job-1")], "nextCursor": "n2"}))
            }
        })
        .await;
        let t = queue_tool(&base);
        for args in [json!({"action":"queue","subaction":"ls","page_size":5}), json!({"action":"queue","subaction":"ls","cursor":"c1"})] {
            let r = t.execute(args).await.unwrap().content;
            assert_eq!(r["data"]["nextCursor"], "n2", "{r}");
            assert_eq!(r["data"]["activities"][0]["input"]["command"], "run-it", "the raw page, not the summary");
        }
        assert!(seen.lock().unwrap()[0].contains("pageSize=5"));
        assert!(seen.lock().unwrap()[1].contains("cursor=c1"));

        let full = t.execute(json!({"action":"queue","subaction":"get","id":"job-1","full":true})).await.unwrap().content;
        assert_eq!(full["data"]["result"]["exit_code"], 0, "{full}");
        assert_eq!(full["data"]["input"]["study_id"], "st-1");
        let brief = t.execute(json!({"action":"queue","subaction":"get","id":"job-1"})).await.unwrap().content;
        assert!(brief["data"].get("input").is_none() && brief["data"].get("command").is_none(), "{brief}");
    }

    #[tokio::test]
    async fn a_listing_cut_by_the_page_cap_says_truncated_with_the_real_count() {
        let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = n.clone();
        let (base, _) = serve_paths(move |path| {
            if path.contains("/activities/") {
                return (404, json!({"error": "not found"}));
            }
            let i = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (200, json!({"activities": [record(&format!("old-{i}"))], "nextCursor": format!("c{i}")}))
        })
        .await;
        let t = queue_tool(&base);
        let r = t.execute(json!({"action":"queue","subaction":"ls","limit":3})).await.unwrap().content;
        assert_eq!(r["data"]["truncated"], true, "{r}");
        assert_eq!(r["data"]["fetched"], MAX_LIST_PAGES);
        // A job that is not in a cut listing is not reported as absent.
        let g = t.execute(json!({"action":"queue","subaction":"get","id":"recent-job"})).await.unwrap().content;
        assert!(g["error"]["message"].as_str().unwrap().contains("truncated"), "{g}");
    }
}
