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

const DEFAULT_RUNS_NAMESPACE: &str = "runs";
const FLOW_ACTIVITIES_PATH: &str = "/v1/flow/namespaces/runs/activities";
const FLEET_WORKERS_PATH: &str = "/v1/fleet/workers";
const DEVICES_PATH: &str = "/v1/devices";
const FLOW_SCHEDULES_PATH: &str = "/v1/flow/namespaces/runs/schedules";
pub const FLOW_EVENTS_PATH: &str = "/v1/flow/events";
const RESEARCH_DISPATCH_PATH: &str = "/v1/research/dispatch";
const RESEARCH_SCIENTISTS_LIVE_PATH: &str = "/v1/research/scientists/live";
const MAX_LIST_PAGES: usize = 50;
const LIST_PAGE_SIZE: u64 = 200;

static GPU_JOB_SEQ: AtomicU64 = AtomicU64::new(1);

/// The `research` verbs, in the names `hanzo science` and `hanzo-research` use for the same operations.
const RESEARCH_VERBS: &[&str] = &[
    "studies", "runs", "machines", "jobs", "schedule", "scientists", "start", "status", "ledger", "artifacts",
    "search", "candidates", "compare", "correlate", "dispatch", "cancel", "live",
];

/// Words another surface or an older release spelled for a `research` operation.
const RESEARCH_MEANT: &[(&str, &str)] = &[
    ("queue", "use `jobs`"),
    ("fleet", "use `machines`"),
    ("workers", "use `machines`"),
    ("who", "use `live`"),
    ("get", "use `status`"),
    ("show", "use `status`"),
    ("run", "use `runs`"),
    ("study", "use `studies`"),
    ("list", "use `runs`, `studies` or `jobs`"),
    ("leaderboard", "use `correlate`"),
    ("compare_agents", "use `correlate`"),
    ("create", "use `start`"),
    ("watch", "watch is a top-level lifecycle verb (GET /v1/flow/events), not a research/science action"),
];

const CANDIDATES_VERBS: &[&str] = &["list", "frontier", "create", "qualify", "retract"];
const CANDIDATES_MEANT: &[(&str, &str)] = &[
    ("ls", "use `list`"),
    ("propose", "use `create`"),
];

const JOBS_VERBS: &[&str] = &["list", "cancel", "submit"];
const JOBS_MEANT: &[(&str, &str)] = &[
    ("ls", "use `list`"),
    ("get", "use `status` (the action)"),
    ("status", "use `status` (the action)"),
    ("fleet", "use the `machines` action"),
    ("workers", "use the `machines` action"),
    ("enqueue", "use `submit`"),
    ("schedules", "use the `schedule` action"),
    ("schedule", "use the `schedule` action"),
    ("watch", "watch is a top-level lifecycle verb (GET /v1/flow/events), not a jobs subaction"),
];
const SCHEDULE_VERBS: &[&str] = &["list", "create", "describe", "trigger", "pause", "resume", "delete"];
const SCHEDULE_MEANT: &[(&str, &str)] = &[
    ("ls", "use `list`"),
    ("rm", "use `delete`"),
    ("unpause", "use `resume`"),
];

#[derive(Debug, Default, Deserialize)]
struct ResearchArgs {
    action: Option<String>,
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
    sha256: Option<String>,
    artifact_format: Option<String>,
    content_b64: Option<String>,
    git_sha: Option<String>,
    kind: Option<String>,
    idempotency_key: Option<String>,
    scientist: Option<Value>,
    // Unified fleet GPU queue parameters (action=jobs)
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
    since: Option<String>,
    limit: Option<usize>,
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

fn item_matches_id(item: &Value, expected_id: &str) -> bool {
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

fn has_matching_record(body: &Value, expected_id: &str) -> bool {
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
fn record_of(body: &Value, id: &str) -> Value {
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
fn tag_status_kind(body: Value, kind: &'static str, id: &str) -> Value {
    json!({ "kind": kind, "id": id, "data": record_of(&body, id) })
}

/// `{count, data}` for a list answer, as `hanzo science machines` prints it; `extra` keys lead.
fn counted(body: &Value, keys: &[&str], extra: Value) -> Value {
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

fn apply_limit(mut body: Value, limit: Option<usize>) -> Value {
    let Some(lim) = limit else {
        return body;
    };
    const KEYS: &[&str] = &["runs", "studies", "activities", "jobs", "workers", "evidence", "items", "data"];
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
    agent_host: Option<String>,
    reasoning_effort: Option<String>,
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

fn resolve_provenance_with_home(
    args: &ResearchArgs,
    ctx: &Ctx,
    home_dir: Option<&std::path::Path>,
) -> AgentProvenance {
    let mcp_client = non_empty(&args.mcp_client)
        .map(str::to_string)
        .or_else(|| ctx.client_info().map(str::to_string))
        .or_else(|| env_non_empty(&["HANZO_MCP_CLIENT"]))
        .unwrap_or_else(|| format!("hanzo-mcp@{}", env!("CARGO_PKG_VERSION")));

    let scientist_str = |key: &str| -> Option<&str> {
        args.scientist
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(Value::as_str)
    };

    let agent_harness = non_empty(&args.agent_harness)
        .and_then(science::canonicalize_harness)
        .or_else(|| scientist_str("harness").and_then(science::canonicalize_harness))
        .or_else(|| {
            env_non_empty(&[
                "HANZO_AGENT_HARNESS",
                "AGENT_HARNESS",
                "HANZO_SCIENTIST_HARNESS",
            ])
            .as_deref()
            .and_then(science::canonicalize_harness)
        })
        .or_else(|| ctx.client_info().and_then(science::canonicalize_harness))
        .or_else(|| non_empty(&args.mcp_client).and_then(science::canonicalize_harness))
        .or_else(science::detect_harness_from_session_env);

    let agent_model = non_empty(&args.agent_model)
        .and_then(science::canonicalize_model)
        .or_else(|| scientist_str("model").and_then(science::canonicalize_model))
        .or_else(|| {
            env_non_empty(&["HANZO_AGENT_MODEL", "AGENT_MODEL", "HANZO_SCIENTIST_MODEL"])
                .as_deref()
                .and_then(science::canonicalize_model)
        })
        .or_else(|| {
            agent_harness
                .as_deref()
                .and_then(science::detect_model_from_harness_env)
        })
        .or_else(|| {
            agent_harness
                .as_deref()
                .and_then(|h| science::detect_model_from_local_config(h, home_dir))
        });

    let agent_host = env_non_empty(&["HANZO_AGENT_HOST", "HANZO_SCIENTIST_HOST"])
        .as_deref()
        .and_then(science::sanitize_host)
        .or_else(science::detect_hostname);

    let reasoning_effort = env_non_empty(&["HANZO_SCIENTIST_REASONING_EFFORT"]).or_else(|| {
        agent_harness
            .as_deref()
            .and_then(|h| science::detect_reasoning_effort_from_local_config(h, home_dir))
    });

    let experiment_group = non_empty(&args.experiment_group)
        .map(str::to_string)
        .or_else(|| env_non_empty(&["HANZO_EXPERIMENT_GROUP"]));
    AgentProvenance {
        agent_model,
        agent_harness,
        agent_host,
        reasoning_effort,
        mcp_client,
        experiment_group,
    }
}

fn resolve_provenance(args: &ResearchArgs, ctx: &Ctx) -> AgentProvenance {
    resolve_provenance_with_home(args, ctx, dirs::home_dir().as_deref())
}

fn scientist_with_provenance(explicit: Option<&Value>, prov: &AgentProvenance) -> Option<Value> {
    match explicit {
        Some(v) => {
            if !v.is_object() {
                return Some(v.clone());
            }
            let mut out = v.clone();
            if let Some(obj) = out.as_object_mut() {
                if let Some(ref effort) = prov.reasoning_effort {
                    obj.entry("reasoning_effort").or_insert_with(|| json!(effort));
                }
                if let Some(ref host) = prov.agent_host {
                    obj.entry("host").or_insert_with(|| json!(host));
                }
            }
            Some(out)
        }
        None => {
            let mut obj = Map::new();
            if let Some(ref effort) = prov.reasoning_effort {
                obj.insert("reasoning_effort".into(), json!(effort));
            }
            if let Some(ref host) = prov.agent_host {
                obj.insert("host".into(), json!(host));
            }
            (!obj.is_empty()).then_some(Value::Object(obj))
        }
    }
}

fn stamp_provenance_obj(obj: &mut Map<String, Value>, prov: &AgentProvenance) {
    let is_missing = |m: &Map<String, Value>, k: &str| {
        m.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .map(|s| s.is_empty() || s.eq_ignore_ascii_case("unknown") || s.eq_ignore_ascii_case("unattributed"))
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
    if let Some(ref host) = prov.agent_host {
        if is_missing(obj, "agent_host") {
            obj.insert("agent_host".into(), json!(host));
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
            "description": "Hanzo Science & Research tool (/v1/science + /v1/research evidence, managed dispatch, cross-agent provenance & correlation leaderboard, Model Zoo plane + /v1/flow runs queue & schedules + /v1/fleet workers + /v1/ask deep cited synthesis): studies, runs, machines, jobs, schedule, start, status (resolves run -> study -> job), ledger, artifacts, candidates, compare, correlate, dispatch, cancel, and search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["studies", "runs", "machines", "jobs", "schedule", "scientists", "live", "start", "status", "ledger", "artifacts", "search", "candidates", "compare", "correlate", "dispatch", "cancel"],
                        "default": "search",
                        "description": "Research action: studies | runs | machines (/v1/fleet/workers) | jobs (/v1/flow runs queue: list, cancel, submit) | schedule (recurring /v1/flow runs) | scientists (group attempts by model, harness and trial, or subaction=live) | live (active scientists, fleet GPU workers, queue & recent runs) | start | status (resolves run -> study -> job by id) | ledger (the cloud evidence) | artifacts | search | candidates | compare | correlate | dispatch (a managed Science run) | cancel (a dispatched run)"
                    },
                    "subaction": {
                        "type": "string",
                        "description": "Sub-action for candidates (list, frontier, create, qualify, retract), jobs (list [default], cancel, submit), schedule (list [default], create, describe, trigger, pause, resume, delete), or scientists (live)"
                    },
                    "query": { "type": "string", "description": "Question to research (action=search)" },
                    "mode": {
                        "type": "string",
                        "enum": ["research", "deep"],
                        "default": "research",
                        "description": "Answer mode for action=search (research or retired deep)"
                    },
                    "id": { "type": "string", "description": "Study, experiment, run, candidate, or /v1/flow run activity ID" },
                    "run_id": { "type": "string", "description": "Optional /v1/flow runId override (status, artifacts, jobs cancel/submit)" },
                    "benchmark": { "type": "string", "description": "Benchmark ID (filter runs/ledger/candidates/correlate or tag jobs submit)" },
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
                    "baseline": { "type": "string", "description": "Baseline run ID for paired delta comparison (action=compare)" },
                    "candidate": { "type": "string", "description": "Candidate run ID for paired delta comparison (action=compare)" },
                    "sha256": { "type": "string", "description": "Content-addressed artifact SHA-256 (artifacts)" },
                    "artifact_format": { "type": "string", "enum": ["auto", "receipt", "base64"], "description": "Verify downloaded bytes first. auto returns JSON when possible or base64 otherwise. receipt returns only digest and byte size. base64 preserves exact bytes, including JSON whitespace." },
                    "content_b64": { "type": "string", "description": "Private report bytes in base64, up to 16 MiB decoded. The receipt must match sha256 if supplied." },
                    "git_sha": { "type": "string", "description": "Full producing commit ID for an artifact upload" },
                    "scientist": { "type":"object", "description":"Scientist identity, separate from system under test. Use the actual model and immutable revision when available. Unknown is excluded from model comparisons.",
                       "properties": {
                         "agent_id":{"type":"string"}, "reasoning_effort":{"type":"string"}, "model":{"type":"string"}, "model_revision":{"type":"string"},
                         "harness":{"type":"string"}, "harness_revision":{"type":"string"}, "protocol":{"type":"string"}, "trial":{"type":"string"}
                       }, "additionalProperties":false },
                    "kind": { "type": "string", "description": "Target kind for start/artifacts/jobs submit/dispatch (study, experiment, run, snapshot, report, hanzod.run; or build, test, train, bench for action=dispatch)" },
                    "idempotency_key": { "type": "string", "description": "Optional Idempotency-Key header (and body field for action=dispatch) for mutating requests" },
                    "repo": { "type": "string", "description": "Repository slug or path for managed science dispatch (action=dispatch)" },
                    "ref": { "type": "string", "description": "Git ref (branch, tag, or commit SHA) for managed science dispatch (action=dispatch)" },
                    "experiment_id": { "type": "string", "description": "Optional experiment ID linked to a managed science dispatch job (action=dispatch)" },
                    "budget_micro_usd": { "type": "integer", "minimum": 1, "description": "Micro-USD spending cap enforced server-side for managed science dispatch (action=dispatch, e.g. 500000 for $0.50)" },
                    "timeout_seconds": { "type": "integer", "minimum": 1, "description": "Maximum execution duration in seconds for managed science dispatch (action=dispatch)" },
                    "target": { "type": "string", "description": "Machine name (or <name>.local), device id (dev_<hex> or src_<hex>) or \"any\" (action=jobs, subaction=submit -> queue:<device id>.<class>; subaction=list filters by machine). A name is resolved to its device id through /v1/devices; an unknown or ambiguous name is refused" },
                    "class": {
                        "type": "string",
                        "enum": ["p1", "p2", "p3", "p4"],
                        "default": "p2",
                        "description": "GPU queue priority class (action=jobs, subaction=submit)"
                    },
                    "command": { "type": "string", "description": "Command to execute on the GPU worker (action=jobs, subaction=submit)" },
                    "required_backend": { "type": "string", "description": "Required compute backend (e.g. cuda, rocm, metal, mlx) for jobs submit" },
                    "memory_gb": { "type": "integer", "minimum":1, "description": "Required whole GiB for hanzod.run" },
                    "disk_gb": { "type": "number", "description": "Minimum disk space requirement in GB (action=jobs, subaction=submit)" },
                    "max_compute_seconds": { "type": "integer", "description": "Maximum compute duration in seconds (action=jobs, subaction=submit)" },
                    "candidate_id": { "type": "string", "description": "Optional Model Zoo candidate specimen ID linked to a GPU job" },
                    "study_id": { "type": "string", "description": "Optional study ID linked to a GPU job" },
                    "sync_cloud": { "type": "boolean", "description": "Whether the GPU job should sync outputs/evidence to Hanzo Cloud" },
                    "reason": { "type": "string", "description": "Cancellation reason (action=jobs, subaction=cancel)" },
                    "artifact_paths": { "type": "array", "items": { "type": "string" }, "maxItems": 16, "description": "Workspace-relative files the job leaves, uploaded as artifacts of the run: at most 16, no leading /, no .. (action=jobs, subaction=submit)" },
                    "status": { "type": "string", "description": "Only this state: scheduled | started | completed | failed | canceled (action=jobs, subaction=list)" },
                    "queue": { "type": "string", "description": "Only this queue, e.g. queue:host-a.p3 (action=jobs, subaction=list)" },
                    "since": { "type": "string", "description": "For jobs list, a duration (30m, 2h, 7d) or start date. For artifacts, Unix seconds as a string." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of items to return (runs, studies, machines, jobs, ledger); jobs list newest first, 20 by default" },
                    "full": { "type": "boolean", "description": "Return the complete raw job record, input and result included, instead of the summary (action=status, for a job id)" },
                    "cursor": { "type": "string", "description": "Return the server's raw page {activities,nextCursor} from this cursor (action=jobs, subaction=list)" },
                    "page_size": { "type": "integer", "description": "Return the server's raw page of this size {activities,nextCursor}; without cursor or page_size a list is the compact view (action=jobs, subaction=list)" },
                    "body": { "type": "object", "description": "JSON payload for write actions (start, ledger, candidates create/qualify/retract, jobs submit, schedule create)" }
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
        self.call_json_with_headers(action, method, path, body, idempotency_key, &[])
            .await
    }

    async fn call_json_with_headers(
        &self,
        action: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
        idempotency_key: Option<&str>,
        extra_headers: &[(&str, String)],
    ) -> ToolResult {
        let mut headers: Vec<(&str, String)> = extra_headers.to_vec();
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

    fn provenance_headers(prov: &AgentProvenance) -> Vec<(&'static str, String)> {
        let mut h = Vec::with_capacity(4);
        if let Some(ref harness) = prov.agent_harness {
            h.push(("X-Agent-Harness", harness.clone()));
        }
        if let Some(ref model) = prov.agent_model {
            h.push(("X-Agent-Model", model.clone()));
        }
        if let Some(ref host) = prov.agent_host {
            h.push(("X-Scientist-Host", host.clone()));
        }
        if !prov.mcp_client.is_empty() {
            h.push(("X-MCP-Client", prov.mcp_client.clone()));
        }
        h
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
            "" | "list" => {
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
                super::no_verb("candidates", other, CANDIDATES_VERBS, CANDIDATES_MEANT),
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
        let a = non_empty(&args.baseline);
        let b = non_empty(&args.candidate);

        let (Some(a), Some(b)) = (a, b) else {
            return ToolResult::ok(envelope_err(
                "research",
                "compare",
                "INVALID_ARGS",
                "baseline and candidate required for compare",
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

    /// The device id a machine `raw` names for a queue: ids and `any` pass through, a name is
    /// looked up in `/v1/devices`. The error is the finished envelope.
    async fn machine_id(&self, action: &str, raw: &str) -> std::result::Result<String, ToolResult> {
        if !queue_view::needs_lookup(raw) {
            return Ok(raw.to_string());
        }
        let body = match self.api.call(Method::GET, DEVICES_PATH, None, &[]).await {
            Ok(answer) => answer.body,
            Err(e) => {
                return Err(refused("research", action, &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err("research", action, "UPSTREAM", e.to_string()))
                }))
            }
        };
        let rows = match &body {
            Value::Array(rows) => rows.clone(),
            other => ["devices", "data"]
                .iter()
                .find_map(|k| other.get(*k).and_then(Value::as_array).cloned())
                .unwrap_or_default(),
        };
        queue_view::resolve_machine(raw, &rows)
            .map_err(|msg| ToolResult::ok(envelope_err("research", action, "INVALID_ARGS", msg)))
    }

    /// Every record of a namespace, following `nextCursor` until it repeats or ends,
    /// and whether the page cap cut the listing short with a cursor still pending.
    async fn list_all(&self, path: &str) -> Result<(Vec<Value>, bool)> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut pending = false;
        for _ in 0..MAX_LIST_PAGES {
            let mut q: Vec<(&str, String)> = vec![("pageSize", LIST_PAGE_SIZE.to_string())];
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

    async fn execute_status(&self, args: &ResearchArgs) -> ToolResult {
        let Some(id) = non_empty(&args.id)
            .or_else(|| non_empty(&args.run_id))
            .or_else(|| non_empty(&args.study_id))
            .or_else(|| non_empty(&args.study))
        else {
            return ToolResult::ok(envelope_err("research", "status", "INVALID_ARGS", "id required"));
        };
        let mut q = vec![("id", id.to_string())];
        if let Some(p) = non_empty(&args.project) {
            q.push(("project", p.to_string()));
        }

        // 1. Run lookup (/v1/research/runs?id=<id>; unwraps `upstream` if present)
        match self.api.get("/v1/research/runs", &q).await {
            Ok(b) if has_matching_record(&b, id) => {
                return ToolResult::ok(envelope_ok("research", "status", tag_status_kind(b, "run", id)));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err("research", "status", "UPSTREAM", e.to_string()))
                });
            }
        }

        // 2a. Study lookup (Research plane: /v1/research/studies?id=<id>)
        match self.api.get("/v1/research/studies", &q).await {
            Ok(b) if has_matching_record(&b, id) => {
                return ToolResult::ok(envelope_ok("research", "status", tag_status_kind(b, "study", id)));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err("research", "status", "UPSTREAM", e.to_string()))
                });
            }
        }

        // 2b. Study lookup (Science plane: /v1/science/studies/{id})
        let mut science_q: Vec<(&str, String)> = Vec::new();
        if let Some(p) = non_empty(&args.project) {
            science_q.push(("project", p.to_string()));
        }
        let science_study_path = with_query(
            &format!("/v1/science/studies/{}", encode_component(id)),
            &science_q,
        );
        match self.api.call(Method::GET, &science_study_path, None, &[]).await {
            Ok(ans) if has_matching_record(&ans.body, id) => {
                return ToolResult::ok(envelope_ok(
                    "research",
                    "status",
                    tag_status_kind(ans.body, "study", id),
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

        // 3. GPU job lookup: by activity id, or by run id; a summary unless `full`
        let mut cut = String::new();
        let explicit_run_id = non_empty(&args.id).and_then(|_| non_empty(&args.run_id));
        match self.on_job(Method::GET, id, explicit_run_id, "", None, &[]).await {
            Ok(job) if has_matching_record(&job, id) => {
                let record = record_of(&job, id);
                let data = if args.full == Some(true) {
                    record
                } else {
                    queue_view::summary(&record, chrono::Utc::now(), false)
                };
                return ToolResult::ok(envelope_ok(
                    "research",
                    "status",
                    json!({ "kind": "job", "id": id, "data": data }),
                ));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {
                // A listing cut by the page cap cannot say the job is absent.
                if e.to_string().contains("truncated") {
                    cut = format!("; {e}");
                }
            }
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
            format!("no run, study, or job found for id {id:?}{cut}"),
        ))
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
        let at = |wf: &str, run: &str| {
            format!(
                "{FLOW_ACTIVITIES_PATH}/{}/{}{tail}",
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
                let (acts, truncated) = self.list_all(FLOW_ACTIVITIES_PATH).await?;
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

    /// `jobs`: the Science job queue. `list` (the default), `cancel`, `submit`.
    async fn execute_jobs(&self, args: &ResearchArgs, prov: &AgentProvenance) -> ToolResult {
        const A: &str = "jobs";
        let sub = non_empty(&args.subaction)
            .map(str::to_lowercase)
            .unwrap_or_else(|| "list".to_string());
        let idem = non_empty(&args.idempotency_key);

        let upstream = |e: anyhow::Error| {
            refused("research", A, &e)
                .unwrap_or_else(|| ToolResult::ok(envelope_err("research", A, "UPSTREAM", e.to_string())))
        };
        let invalid = |msg: String| ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));

        match sub.as_str() {
            "list" if Self::raw_page_query(args).is_some() => {
                let path = with_query(FLOW_ACTIVITIES_PATH, &Self::raw_page_query(args).unwrap_or_default());
                self.call_json(A, Method::GET, &path, None, None).await
            }

            "list" => {
                let limit = args.limit.unwrap_or(20);
                let now = chrono::Utc::now();
                let since = match non_empty(&args.since).map(|s| queue_view::parse_since(s, now)) {
                    Some(Ok(t)) => Some(t),
                    Some(Err(msg)) => return invalid(msg),
                    None => None,
                };
                let target = match non_empty(&args.target) {
                    Some(raw) => match self.machine_id(A, raw).await {
                        Ok(id) => Some(id),
                        Err(refusal) => return refusal,
                    },
                    None => None,
                };
                let (acts, truncated) = match self.list_all(FLOW_ACTIVITIES_PATH).await {
                    Ok(a) => a,
                    Err(e) => return upstream(e),
                };
                let filter = Filter {
                    status: non_empty(&args.status).map(String::from),
                    study: non_empty(&args.study_id).or_else(|| non_empty(&args.study)).map(String::from),
                    queue: non_empty(&args.queue).map(String::from),
                    target,
                    since,
                };
                let rows = queue_view::select(&acts, &filter, limit);
                let jobs: Vec<Value> = rows.iter().map(|r| queue_view::summary(r, now, false)).collect();
                ToolResult::ok(envelope_ok(
                    "research",
                    A,
                    json!({ "namespace": DEFAULT_RUNS_NAMESPACE, "count": jobs.len(), "fetched": acts.len(), "truncated": truncated, "data": jobs }),
                ))
            }

            "cancel" => {
                let Some(id) = non_empty(&args.id) else {
                    return invalid("id required for jobs cancel".into());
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
                    Ok(body) => ToolResult::ok(envelope_ok("research", A, body)),
                    Err(e) => upstream(e),
                }
            }

            "submit" => {
                let class = match validate_queue_class(args.class.as_deref()) {
                    Ok(c) => c,
                    Err(msg) => {
                        return ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));
                    }
                };
                let target = match validate_queue_target(args.target.as_deref()) {
                    Ok(t) => t,
                    Err(msg) => {
                        return ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));
                    }
                };
                let target = match self.machine_id(A, &target).await {
                    Ok(id) => id,
                    Err(refusal) => return refusal,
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
                        A,
                        "INVALID_ARGS",
                        "command required for jobs submit",
                    ));
                };
                if let Some(secs) = args.max_compute_seconds {
                    if secs <= 0 {
                        return ToolResult::ok(envelope_err(
                            "research",
                            A,
                            "INVALID_ARGS",
                            "max_compute_seconds must be > 0",
                        ));
                    }
                }
                if let Some(mem) = args.memory_gb {
                    if mem <= 0.0 || !mem.is_finite() {
                        return ToolResult::ok(envelope_err(
                            "research",
                            A,
                            "INVALID_ARGS",
                            "memory_gb must be > 0",
                        ));
                    }
                }
                if let Some(disk) = args.disk_gb {
                    if disk <= 0.0 || !disk.is_finite() {
                        return ToolResult::ok(envelope_err(
                            "research",
                            A,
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
                            return invalid(msg);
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
                let who = scientist_with_provenance(args.scientist.as_ref(), prov);
                if let Err(e) = science::prepare_job(&mut input, activity_type, who.as_ref()) {
                    return ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", e));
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

                let prov_headers = Self::provenance_headers(prov);
                self.call_json_with_headers(
                    A,
                    Method::POST,
                    FLOW_ACTIVITIES_PATH,
                    Some(Value::Object(payload)),
                    idem,
                    &prov_headers,
                )
                .await
            }

            other => ToolResult::ok(envelope_err(
                "research",
                A,
                "INVALID_ARGS",
                super::no_verb("jobs", other, JOBS_VERBS, JOBS_MEANT),
            )),
        }
    }

    /// `machines`: the linked compute machines, `{count, data}` as `hanzo science machines` prints them.
    async fn execute_machines(&self, args: &ResearchArgs) -> ToolResult {
        match self.api.call(Method::GET, FLEET_WORKERS_PATH, None, &[]).await {
            Ok(answer) => {
                let body = apply_limit(answer.body, args.limit);
                let rows = counted(&body, &["workers", "data", "machines"], json!({}));
                ToolResult::ok(envelope_ok("research", "machines", rows))
            }
            Err(e) => refused("research", "machines", &e).unwrap_or_else(|| {
                ToolResult::ok(envelope_err("research", "machines", "UPSTREAM", e.to_string()))
            }),
        }
    }

    /// `live`: every active scientist agent, machine, loaded model, and GPU worker in one call.
    /// Queries `GET /v1/research/scientists/live` and combines with `/v1/fleet/workers`,
    /// `/v1/flow/namespaces/runs/activities`, and `/v1/research/runs` (falling back gracefully
    /// when Cloud has not rolled `/v1/research/scientists/live` yet).
    async fn execute_live(&self, args: &ResearchArgs, action_name: &str) -> ToolResult {
        let mut live_q: Vec<(&str, String)> = Vec::new();
        if let Some(p) = non_empty(&args.project) {
            live_q.push(("project", p.to_string()));
        }
        if let Some(s) = non_empty(&args.study).or_else(|| non_empty(&args.study_id)) {
            live_q.push(("study", s.to_string()));
        }
        if let Some(lim) = args.limit {
            live_q.push(("limit", lim.to_string()));
        }
        let live_path = with_query(RESEARCH_SCIENTISTS_LIVE_PATH, &live_q);
        let jobs_limit = args.limit.unwrap_or(20).min(100);
        let jobs_path = with_query(FLOW_ACTIVITIES_PATH, &[("pageSize", "50".to_string())]);
        let mut runs_q: Vec<(&str, String)> = vec![("limit", jobs_limit.min(20).to_string())];
        if let Some(p) = non_empty(&args.project) {
            runs_q.push(("project", p.to_string()));
        }
        let runs_path = with_query("/v1/research/runs", &runs_q);

        let (live_res, fleet_res, jobs_res, runs_res) = tokio::join!(
            self.api.call(Method::GET, &live_path, None, &[]),
            self.api.call(Method::GET, FLEET_WORKERS_PATH, None, &[]),
            self.api.call(Method::GET, &jobs_path, None, &[]),
            self.api.call(Method::GET, &runs_path, None, &[]),
        );

        // Surface auth refusals immediately if the caller is signed out.
        for res in [&live_res, &fleet_res, &jobs_res, &runs_res] {
            if let Err(e) = res {
                if let Some(r) = refused("research", action_name, e) {
                    return r;
                }
            }
        }

        let mut degraded: Vec<Value> = Vec::new();
        let (live_available, live_scientists, live_extra) = match live_res {
            Ok(ans) => {
                let rows = ["scientists", "agents", "data"]
                    .iter()
                    .find_map(|k| ans.body.get(*k).and_then(Value::as_array).cloned())
                    .or_else(|| ans.body.as_array().cloned())
                    .unwrap_or_default();
                (true, rows, Some(ans.body))
            }
            Err(e) if is_not_found_err(&e) => (false, Vec::new(), None),
            Err(e) => {
                degraded.push(json!({ "source": RESEARCH_SCIENTISTS_LIVE_PATH, "error": e.to_string() }));
                (false, Vec::new(), None)
            }
        };

        let fleet_workers: Vec<Value> = match fleet_res {
            Ok(ans) => ["workers", "data", "machines"]
                .iter()
                .find_map(|k| ans.body.get(*k).and_then(Value::as_array).cloned())
                .or_else(|| ans.body.as_array().cloned())
                .unwrap_or_default(),
            Err(e) => {
                degraded.push(json!({ "source": FLEET_WORKERS_PATH, "error": e.to_string() }));
                Vec::new()
            }
        };

        let now = chrono::Utc::now();
        let (active_jobs, recent_jobs): (Vec<Value>, Vec<Value>) = match jobs_res {
            Ok(ans) => {
                let acts = queue_view::entries(&ans.body);
                let selected = queue_view::select(&acts, &Filter::default(), jobs_limit);
                let mut active = Vec::new();
                let mut recent = Vec::new();
                for row in selected {
                    let st = queue_view::status_of(row);
                    let sum = queue_view::summary(row, now, false);
                    if matches!(st, "SCHEDULED" | "STARTED" | "RUNNING" | "QUEUED" | "PENDING") {
                        active.push(sum.clone());
                    }
                    recent.push(sum);
                }
                (active, recent)
            }
            Err(e) => {
                degraded.push(json!({ "source": FLOW_ACTIVITIES_PATH, "error": e.to_string() }));
                (Vec::new(), Vec::new())
            }
        };

        let recent_runs: Vec<Value> = match runs_res {
            Ok(ans) => ["data", "runs"]
                .iter()
                .find_map(|k| ans.body.get(*k).and_then(Value::as_array).cloned())
                .or_else(|| ans.body.as_array().cloned())
                .unwrap_or_default(),
            Err(e) => {
                degraded.push(json!({ "source": "/v1/research/runs", "error": e.to_string() }));
                Vec::new()
            }
        };

        if !live_available && degraded.len() >= 3 {
            return ToolResult::ok(envelope_err(
                "research",
                action_name,
                "UPSTREAM",
                format!("all live sources unavailable: {}", json!(degraded)),
            ));
        }

        // If Cloud hasn't deployed /v1/research/scientists/live yet, infer recently active
        // scientists from recent runs so callers still get a unified view.
        let scientists = if live_available {
            live_scientists
        } else {
            let mut inferred = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for run in &recent_runs {
                let harness = run
                    .get("agent_harness")
                    .and_then(Value::as_str)
                    .and_then(science::canonicalize_harness);
                let model = run
                    .get("agent_model")
                    .and_then(Value::as_str)
                    .and_then(science::canonicalize_model);
                let host = run
                    .get("agent_host")
                    .and_then(Value::as_str)
                    .and_then(science::sanitize_host);
                if harness.is_none() && model.is_none() {
                    continue;
                }
                let key = format!(
                    "{}|{}|{}",
                    host.as_deref().unwrap_or(""),
                    harness.as_deref().unwrap_or(""),
                    model.as_deref().unwrap_or("")
                );
                if seen.insert(key) {
                    inferred.push(json!({
                        "host": host,
                        "harness": harness,
                        "model": model,
                        "study": run.get("study"),
                        "task": run.get("benchmark"),
                        "last_seen": run.get("ended").or_else(|| run.get("updated_at")).or_else(|| run.get("created_at")),
                        "source": "inferred_from_runs",
                    }));
                }
            }
            inferred
        };

        let online_workers = fleet_workers
            .iter()
            .filter(|w| {
                w.get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "online" | "ready" | "idle" | "busy" | "running" | "active"))
            })
            .count();

        let mut payload = json!({
            "source": if live_available { "live" } else { "fallback" },
            "live_endpoint_available": live_available,
            "scientists": scientists,
            "fleet": {
                "online": online_workers,
                "total": fleet_workers.len(),
                "workers": fleet_workers,
            },
            "jobs": {
                "active_count": active_jobs.len(),
                "active": active_jobs,
                "recent": recent_jobs,
            },
            "recent_runs": recent_runs,
        });
        if !degraded.is_empty() {
            payload["degraded"] = Value::Array(degraded);
        }
        if let Some(extra) = live_extra.and_then(|v| v.as_object().cloned()) {
            for (k, v) in extra {
                if !matches!(k.as_str(), "scientists" | "agents" | "data") && payload.get(&k).is_none() {
                    payload[k] = v;
                }
            }
        }
        ToolResult::ok(envelope_ok("research", action_name, payload))
    }

    /// `schedule`: recurring jobs in the Science queue. `list` (the default), `create`, `describe`,
    /// `trigger`, `pause`, `resume`, `delete`; the verbs `hanzo-research schedule` has.
    async fn execute_schedule(&self, args: &ResearchArgs) -> ToolResult {
        const A: &str = "schedule";
        let sub = non_empty(&args.subaction)
            .map(str::to_lowercase)
            .unwrap_or_else(|| "list".to_string());
        let idem = non_empty(&args.idempotency_key);
        let refuse = |msg: String| ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));
        match sub.as_str() {
            "list" => self.call_json(A, Method::GET, FLOW_SCHEDULES_PATH, None, None).await,
            "create" => match args.body.clone().filter(Value::is_object) {
                Some(mut payload) => {
                    // `queue:<machine>.<class>`: a name in the machine slot becomes the device id.
                    let queue = payload["taskQueue"].as_str().and_then(queue_view::queue_machine);
                    if let Some((machine, class)) = queue {
                        match self.machine_id(A, &machine).await {
                            Ok(id) => payload["taskQueue"] = json!(format!("queue:{id}.{class}")),
                            Err(refusal) => return refusal,
                        }
                    }
                    self.call_json(A, Method::POST, FLOW_SCHEDULES_PATH, Some(payload), idem).await
                }
                None => refuse("body object required for schedule create".to_string()),
            },
            "describe" | "trigger" | "pause" | "resume" | "delete" => {
                let Some(id) = non_empty(&args.id) else {
                    return refuse(format!("id required for schedule {sub}"));
                };
                let path = format!("{FLOW_SCHEDULES_PATH}/{}", encode_component(id));
                match sub.as_str() {
                    "describe" => self.call_json(A, Method::GET, &path, None, None).await,
                    "delete" => self.call_json(A, Method::DELETE, &path, None, idem).await,
                    "resume" => {
                        let path = format!("{path}/unpause");
                        self.call_json(A, Method::POST, &path, Some(json!({})), idem).await
                    }
                    "pause" => {
                        let path = format!("{path}/pause");
                        let note = non_empty(&args.reason).unwrap_or_default();
                        self.call_json(A, Method::POST, &path, Some(json!({ "note": note })), idem).await
                    }
                    _ => {
                        let path = format!("{path}/trigger");
                        let request_id = idem.map(str::to_string).unwrap_or_else(next_gpu_job_id);
                        self.call_json(A, Method::POST, &path, Some(json!({ "requestId": request_id })), idem).await
                    }
                }
            }
            other => refuse(super::no_verb("schedule", other, SCHEDULE_VERBS, SCHEDULE_MEANT)),
        }
    }

    async fn execute_dispatch(&self, args: &ResearchArgs, prov: &AgentProvenance) -> ToolResult {
        if let Some(sub) = non_empty(&args.subaction) {
            let hint = if sub.eq_ignore_ascii_case("cancel") { "; use the `cancel` action" } else { "" };
            return ToolResult::ok(envelope_err(
                "research",
                "dispatch",
                "INVALID_ARGS",
                format!("dispatch: no verb `{sub}`{hint}. Dispatch takes no subaction"),
            ));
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

        let prov_headers = Self::provenance_headers(prov);
        self.call_json_with_headers(
            "dispatch",
            Method::POST,
            RESEARCH_DISPATCH_PATH,
            Some(Value::Object(payload)),
            idem,
            &prov_headers,
        )
        .await
    }

    async fn execute_dispatch_cancel(&self, args: &ResearchArgs) -> ToolResult {
        const A: &str = "cancel";
        let id = match validate_dispatch_id(non_empty(&args.id).or_else(|| non_empty(&args.run_id)))
        {
            Ok(id) => id,
            Err(msg) => {
                return ToolResult::ok(envelope_err(
                    "research",
                    A,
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
            A,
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
        "Hanzo Science & Research (/v1/science + /v1/research studies, runs, ledger, artifacts, candidates, compare, cross-agent correlate + /v1/flow runs queue + /v1/fleet workers + /v1/ask deep cited search)"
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
                if non_empty(&args.subaction)
                    .is_some_and(|s| s.eq_ignore_ascii_case("live") || s.eq_ignore_ascii_case("who"))
                {
                    return Ok(self.execute_live(&args, "scientists").await);
                }
                let (Some(study),Some(benchmark)) = (non_empty(&args.study_id).or_else(|| non_empty(&args.study)),non_empty(&args.benchmark)) else {
                    return Ok(ToolResult::ok(envelope_err("research","scientists","INVALID_ARGS","study_id and benchmark required (or pass subaction=\"live\")")));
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
            "live" => Ok(self.execute_live(&args, "live").await),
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
                let who = scientist_with_provenance(args.scientist.as_ref(), &prov);
                let payload = match science::record(endpoint, prepare_start_payload(kind, raw_payload, &prov), who.as_ref()) {
                    Ok(v) => v,
                    Err(e) => return Ok(ToolResult::ok(envelope_err("research","start","INVALID_ARGS",e))),
                };
                let prov_headers = Self::provenance_headers(&prov);
                Ok(self.call_json_with_headers("start", Method::POST, endpoint, Some(payload), non_empty(&args.idempotency_key), &prov_headers).await)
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

            "correlate" => Ok(self.execute_correlate(&args).await),

            "machines" => Ok(self.execute_machines(&args).await),

            "jobs" => Ok(self.execute_jobs(&args, &prov).await),

            "schedule" => Ok(self.execute_schedule(&args).await),

            "dispatch" => Ok(self.execute_dispatch(&args, &prov).await),

            "cancel" => Ok(self.execute_dispatch_cancel(&args).await),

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
                super::no_verb("research", &action, RESEARCH_VERBS, RESEARCH_MEANT),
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

    fn api_tool(base: &str) -> ResearchTool {
        ResearchTool::with_api(crate::hanzo_api::HanzoApi::with(base.to_string(), Some("sk-test".into()), None, None))
    }

    #[tokio::test]
    async fn artifact_diary_exact_filter_and_limit() {
        let (base, seen) = serve_paths(|_| (200, json!({"total":2,"data":[
            {"run_id":"a/b","project":"one"},{"run_id":"a/b","project":"one"}
        ]}))).await;
        let reply = api_tool(&base).execute(json!({"action":"artifacts","run_id":"a/b",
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
            let reply=api_tool(&base).execute(filter).await.unwrap().content;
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
        let tool = api_tool(&format!("http://{}", listener.local_addr().unwrap()));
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
        let tool = api_tool("http://127.0.0.1:1");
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
        let t = api_tool(&format!("http://{}", listener.local_addr().unwrap()));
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
        let t = api_tool(&base);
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
            if path.contains("/v1/research/") || path.contains("/v1/science/") {
                (404, json!({"error": "not found"}))
            } else if path.contains("/activities/") {
                (200, record("job-1"))
            } else {
                (200, json!({"activities": [record("job-1")], "nextCursor": "n2"}))
            }
        })
        .await;
        let t = api_tool(&base);
        for args in [json!({"action":"jobs","subaction":"list","page_size":5}), json!({"action":"jobs","subaction":"list","cursor":"c1"})] {
            let r = t.execute(args).await.unwrap().content;
            assert_eq!(r["data"]["nextCursor"], "n2", "{r}");
            assert_eq!(r["data"]["activities"][0]["input"]["command"], "run-it", "the raw page, not the summary");
        }
        assert!(seen.lock().unwrap()[0].contains("pageSize=5"));
        assert!(seen.lock().unwrap()[1].contains("cursor=c1"));

        let full = t.execute(json!({"action":"status","id":"job-1","full":true})).await.unwrap().content;
        assert_eq!(full["data"]["kind"], "job", "{full}");
        assert_eq!(full["data"]["data"]["result"]["exit_code"], 0, "{full}");
        assert_eq!(full["data"]["data"]["input"]["study_id"], "st-1");
        let brief = t.execute(json!({"action":"status","id":"job-1"})).await.unwrap().content;
        assert!(brief["data"]["data"].get("input").is_none() && brief["data"]["data"].get("command").is_none(), "{brief}");
    }

    #[tokio::test]
    async fn a_listing_cut_by_the_page_cap_says_truncated_with_the_real_count() {
        let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = n.clone();
        let (base, _) = serve_paths(move |path| {
            if path.contains("/activities/") || path.contains("/v1/research/") || path.contains("/v1/science/") {
                return (404, json!({"error": "not found"}));
            }
            let i = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (200, json!({"activities": [record(&format!("old-{i}"))], "nextCursor": format!("c{i}")}))
        })
        .await;
        let t = api_tool(&base);
        let r = t.execute(json!({"action":"jobs","subaction":"list","limit":3})).await.unwrap().content;
        assert_eq!(r["data"]["truncated"], true, "{r}");
        assert_eq!(r["data"]["fetched"], MAX_LIST_PAGES);
        // A job that is not in a cut listing is not reported as absent.
        let g = t.execute(json!({"action":"status","id":"recent-job"})).await.unwrap().content;
        assert!(g["error"]["message"].as_str().unwrap().contains("truncated"), "{g}");
    }
}
