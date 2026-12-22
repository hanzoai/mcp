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

#[path = "science_events.rs"]
mod job_events;
mod jobs;
mod records;
mod requests;
#[path = "science_run_pages.rs"]
mod run_pages;
#[path = "science.rs"]
mod science;
use records::*;

/// The live mode name. `deep` is its retired name and resolves to this, exactly
/// as the server resolves it (cloud `apps/answer/mode.go`).
const RESEARCH: &str = "research";

const DEFAULT_RUNS_NAMESPACE: &str = "runs";
const FLOW_ACTIVITIES_PATH: &str = "/v1/flow/namespaces/runs/activities";
// Some deployments serve the paged activity collection only at the worker
// endpoint. The flat Flow runs view caps its scan before ordering by recency.
// This path is used exclusively for reads, never for a submission or cancellation.
const WORKER_ACTIVITIES_READ: &str = "/v1/workflow/namespaces/gpu-jobs/activities";
const FLEET_WORKERS_PATH: &str = "/v1/fleet/workers";
const DEVICES_PATH: &str = "/v1/devices";
const FLOW_SCHEDULES_PATH: &str = "/v1/flow/namespaces/runs/schedules";
pub const FLOW_EVENTS_PATH: &str = "/v1/flow/events";
const RESEARCH_DISPATCH_PATH: &str = "/v1/research/dispatch";
const MAX_LIST_PAGES: usize = 50;
const LIST_PAGE_SIZE: u64 = 200;

static GPU_JOB_SEQ: AtomicU64 = AtomicU64::new(1);

/// The `research` verbs, in the names `hanzo science` and `hanzo-research` use for the same operations.
const RESEARCH_VERBS: &[&str] = &[
    "studies",
    "runs",
    "machines",
    "jobs",
    "schedule",
    "expected_runs",
    "scientists",
    "start",
    "status",
    "ledger",
    "artifacts",
    "search",
    "candidates",
    "compare",
    "correlate",
    "dispatch",
    "cancel",
    "events",
];

/// Words another surface or an older release spelled for a `research` operation.
const RESEARCH_MEANT: &[(&str, &str)] = &[
    ("queue", "use `jobs`"),
    ("fleet", "use `machines`"),
    ("workers", "use `machines`"),
    ("get", "use `status`"),
    ("show", "use `status`"),
    ("run", "use `runs`"),
    ("study", "use `studies`"),
    ("list", "use `runs`, `studies` or `jobs`"),
    ("leaderboard", "use `correlate`"),
    ("compare_agents", "use `correlate`"),
    ("create", "use `start`"),
    (
        "watch",
        "watch is a top-level lifecycle verb (GET /v1/flow/events), not a research/science action",
    ),
];

const CANDIDATES_VERBS: &[&str] = &["list", "frontier", "create", "qualify", "retract"];
const CANDIDATES_MEANT: &[(&str, &str)] = &[("ls", "use `list`"), ("propose", "use `create`")];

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
    (
        "watch",
        "watch is a top-level lifecycle verb (GET /v1/flow/events), not a jobs subaction",
    ),
];
const SCHEDULE_VERBS: &[&str] = &[
    "list", "create", "describe", "trigger", "pause", "resume", "delete",
];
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
    until: Option<String>,
    view: Option<String>,
    measurement_key: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
    #[serde(alias = "pageSize")]
    page_size: Option<u64>,
    full: Option<bool>,
    body: Option<Value>,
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
            "description": "Hanzo Science & Research tool (/v1/science + /v1/research evidence, managed dispatch, cross-agent provenance & correlation leaderboard, Model Zoo plane + /v1/flow runs queue & schedules + /v1/fleet workers + /v1/ask deep cited synthesis): studies, runs, expected_runs, machines, jobs, events (wait for one job via SSE), schedule, start, status (resolves run -> study -> job), ledger, artifacts, candidates, compare, correlate, dispatch, cancel, and search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": RESEARCH_VERBS,
                        "default": "search",
                        "description": "Research action: studies | runs | expected_runs (read-only registration status for a run_id, study, candidate or project, no limit) | machines (/v1/fleet/workers) | jobs (/v1/flow runs queue: list, cancel, submit) | events (wait for one exact activity via SSE, id required, no polling or replay) | schedule (recurring /v1/flow runs) | scientists (group attempts by model, harness and trial, requires benchmark and study_id) | start | status (resolves run -> study -> job by id) | ledger (the cloud evidence) | artifacts | search | candidates | compare | correlate | dispatch (a managed Science run) | cancel (a dispatched run)"
                    },
                    "subaction": {
                        "type": "string",
                        "description": "Sub-action for candidates (list, frontier, create, qualify, retract), jobs (list [default], cancel, submit) or schedule (list [default], create, describe, trigger, pause, resume, delete)"
                    },
                    "query": { "type": "string", "description": "Question to research (action=search)" },
                    "mode": {
                        "type": "string",
                        "enum": ["research", "deep"],
                        "default": "research",
                        "description": "Answer mode for action=search (research or retired deep)"
                    },
                    "id": { "type": "string", "description": "Study, experiment, run, candidate, or /v1/flow run activity ID" },
                    "run_id": { "type": "string", "description": "Expected run ID for expected_runs, or /v1/flow runId (status, artifacts, jobs cancel/submit, events). Events defaults to id. Supply the actual run_id when different." },
                    "namespace": { "type": "string", "enum": ["runs", "gpu-jobs"], "description": "Events namespace (default runs). No cross-namespace fallback." },
                    "wait_ms": { "type": "integer", "minimum": 1, "maximum": 43200000, "description": "Events total wait in milliseconds (default 25000). A timeout leaves state unknown." },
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
                    "metric": { "type": "string", "description": "Filter run measures by metric or rank correlations" },
                    "category": { "type": "string", "description": "Filter measures within runs or correlations by category" },
                    "source": { "type": "string", "enum": ["all", "runs", "experiments"], "description": "Record source for action=correlate (default: all)" },
                    "family": { "type": "string", "description": "Model Zoo family filter (action=candidates)" },
                    "frontier": { "type": "boolean", "description": "Shorthand for subaction=frontier (action=candidates)" },
                    "baseline": { "type": "string", "description": "Baseline run ID for paired delta comparison (action=compare)" },
                    "candidate": { "type": "string", "description": "Run ID for compare, or sha256: plus 64 lowercase hex digits for expected_runs" },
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
                    "since": { "type": "string", "description": "Earliest RFC3339 run start, inclusive. For jobs use a duration or start date. For artifacts use Unix seconds." },
                    "until": { "type": "string", "description": "Latest RFC3339 run start, inclusive." },
                    "view": { "type": "string", "enum": ["summary"], "description": "Optional compact run projection. Omit for provenance." },
                    "measurement_key": { "type": "string", "description": "Look up the measurement identity before dispatch (runs)." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of items to return (runs, studies, machines, jobs, ledger); jobs list newest first, 20 by default" },
                    "full": { "type": "boolean", "description": "Return the complete raw job record, input and result included, instead of the summary (action=status, for a job id)" },
                    "cursor": { "type": "string", "description": "Next page with unchanged filters. Use next for runs or nextCursor for jobs." },
                    "page_size": { "type": "integer", "description": "Runs page size 1 to 200, mutually exclusive with limit. Jobs return raw pages." },
                    "body": { "type": "object", "description": "JSON payload for write actions (start, ledger, candidates create/qualify/retract, jobs submit, schedule create)" }
                }
            }
        })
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
        if params["action"]
            .as_str()
            .is_some_and(|a| a.trim().eq_ignore_ascii_case("events"))
        {
            return Ok(job_events::execute(&self.api, params).await);
        }
        let args: ResearchArgs = match serde_json::from_value(params.clone()) {
            Ok(a) => a,
            Err(e) => {
                return Ok(ToolResult::ok(envelope_err(
                    "research",
                    "parse",
                    "INVALID_ARGS",
                    e.to_string(),
                )))
            }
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
                    Ok(b) => ToolResult::ok(envelope_ok(
                        "research",
                        "studies",
                        apply_limit(b, args.limit),
                    )),
                    Err(e) => refused("research", "studies", &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err(
                            "research",
                            "studies",
                            "UPSTREAM",
                            e.to_string(),
                        ))
                    }),
                })
            }

            "scientists" => Ok(self.execute_scientists(&args).await),
            "expected_runs" => {
                let query = match science::expected_filters(&params) {
                    Ok(query) => query,
                    Err(e) => {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            &action,
                            "INVALID_ARGS",
                            e,
                        )))
                    }
                };
                let path = with_query("/v1/research/expected-runs", &query);
                Ok(match self.api.call(Method::GET, &path, None, &[]).await {
                    Ok(reply) => match science::check_expected(&reply.body, &query) {
                        Ok(()) => ToolResult::ok(envelope_ok("research", &action, reply.body)),
                        Err(e) => {
                            ToolResult::ok(envelope_err("research", &action, "INVALID_RESPONSE", e))
                        }
                    },
                    Err(e) => refused("research", &action, &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err("research", &action, "UPSTREAM", e.to_string()))
                    }),
                })
            }
            "runs" => {
                let mut q = qparams;
                let limit = args.page_size.or(args.limit.map(|v| v as u64));
                if (args.page_size.is_some() && args.limit.is_some())
                    || limit.is_some_and(|n| !(1..=200).contains(&n))
                {
                    return Ok(ToolResult::ok(envelope_err(
                        "research",
                        "runs",
                        "INVALID_ARGS",
                        "Use one of limit or page_size from 1 to 200",
                    )));
                }
                if args.cursor.as_deref().is_some_and(|v| v.trim().is_empty())
                    || args.view.as_deref().is_some_and(|v| v != "summary")
                {
                    return Ok(ToolResult::ok(envelope_err(
                        "research",
                        "runs",
                        "INVALID_ARGS",
                        "Use a nonempty run cursor and omit view or use summary",
                    )));
                }
                for (name, value) in [
                    ("candidate", &args.candidate),
                    ("key", &args.measurement_key),
                    ("category", &args.category),
                    ("metric", &args.metric),
                    ("since", &args.since),
                    ("until", &args.until),
                    ("view", &args.view),
                    ("cursor", &args.cursor),
                ] {
                    if let Some(v) = value {
                        q.push((name, v.clone()));
                    }
                }
                if let Some(lim) = limit {
                    q.push(("limit", lim.to_string()));
                }
                let path = with_query("/v1/research/runs", &q);
                Ok(match self.api.call(Method::GET, &path, None, &[]).await {
                    Ok(answer) => ToolResult::ok(envelope_ok(
                        "research",
                        "runs",
                        apply_limit(answer.body, limit.map(|n| n as usize)),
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
                let payload = match science::record(
                    endpoint,
                    prepare_start_payload(kind, raw_payload, &prov),
                    args.scientist.as_ref(),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            "start",
                            "INVALID_ARGS",
                            e,
                        )))
                    }
                };
                Ok(self
                    .call_json(
                        "start",
                        Method::POST,
                        endpoint,
                        Some(payload),
                        non_empty(&args.idempotency_key),
                    )
                    .await)
            }

            "ledger" => {
                if let Some(payload) = args.body {
                    Ok(
                        match self.api.post("/v1/research/evidence", payload).await {
                            Ok(b) => ToolResult::ok(envelope_ok("research", "ledger", b)),
                            Err(e) => ToolResult::ok(envelope_err(
                                "research",
                                "ledger",
                                "UPSTREAM",
                                e.to_string(),
                            )),
                        },
                    )
                } else {
                    let mut q = qparams.clone();
                    if let Some(lim) = args.limit {
                        q.push(("limit", lim.to_string()));
                    }
                    Ok(match self.api.get("/v1/research/evidence", &q).await {
                        Ok(b) => ToolResult::ok(envelope_ok(
                            "research",
                            "ledger",
                            apply_limit(b, args.limit),
                        )),
                        Err(e) => refused("research", "ledger", &e).unwrap_or_else(|| {
                            ToolResult::ok(envelope_err(
                                "research",
                                "ledger",
                                "UPSTREAM",
                                e.to_string(),
                            ))
                        }),
                    })
                }
            }

            "artifacts" => {
                if let Some(b64) = args.content_b64 {
                    let run = args
                        .run_id
                        .as_deref()
                        .or(args.id.as_deref())
                        .unwrap_or("standalone");
                    Ok(
                        match self
                            .api
                            .write_research_artifact(
                                b64,
                                args.kind.as_deref().unwrap_or("report"),
                                run,
                                args.sha256.as_deref(),
                                args.project.as_deref(),
                                args.git_sha.as_deref(),
                            )
                            .await
                        {
                            Ok(b) => ToolResult::ok(envelope_ok("research", "artifacts", b)),
                            Err(e) => ToolResult::ok(envelope_err(
                                "research",
                                "artifacts",
                                "UPSTREAM",
                                e.to_string(),
                            )),
                        },
                    )
                } else if let Some(sha) = args.sha256.filter(|s| !s.is_empty()) {
                    let format = args.artifact_format.as_deref().unwrap_or("auto");
                    Ok(
                        match self
                            .api
                            .research_artifact(&sha, format, args.project.as_deref())
                            .await
                        {
                            Ok(b) => ToolResult::ok(envelope_ok("research", "artifacts", b)),
                            Err(e) => ToolResult::ok(envelope_err(
                                "research",
                                "artifacts",
                                "UPSTREAM",
                                e.to_string(),
                            )),
                        },
                    )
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
                            return Ok(ToolResult::ok(envelope_err(
                                "research",
                                "artifacts",
                                "INVALID_ARGS",
                                "artifact since expects Unix seconds",
                            )));
                        }
                        filter.push(("since", unix.to_owned()));
                    }
                    if args.limit.is_some_and(|n| n < 1) {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            "artifacts",
                            "INVALID_ARGS",
                            "artifact limit must be positive",
                        )));
                    }
                    let mut reply = match self.api.get("/v1/research/artifacts", &filter).await {
                        Ok(reply) => reply,
                        Err(e) => {
                            return Ok(ToolResult::ok(envelope_err(
                                "research",
                                "artifacts",
                                "UPSTREAM",
                                e.to_string(),
                            )))
                        }
                    };
                    // Cloud serializes its nil slice as null for an empty run.
                    // Bare null, contradictory totals and incomplete pages are errors.
                    if reply.get("data") == Some(&Value::Null) && reply["total"].as_u64() == Some(0)
                    {
                        reply["data"] = json!([]);
                    }
                    let count = reply["data"].as_array().map(|rows| rows.len() as u64);
                    if count.is_none()
                        || count != reply["total"].as_u64()
                        || ["next_cursor", "nextCursor"].iter().any(|key| {
                            let cursor = &reply[*key];
                            !cursor.is_null() && cursor.as_str() != Some("")
                        })
                    {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            "artifacts",
                            "UPSTREAM",
                            "incomplete artifact listing",
                        )));
                    }
                    let Some(rows) = reply.get_mut("data").and_then(Value::as_array_mut) else {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            "artifacts",
                            "UPSTREAM",
                            "invalid artifact listing",
                        )));
                    };
                    if rows.iter().any(|row| {
                        run.is_some_and(|id| row["run_id"] != id)
                            || project.is_some_and(|id| row["project"] != id)
                    }) {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            "artifacts",
                            "UPSTREAM",
                            "artifact listing crossed requested scope",
                        )));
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

            "dispatch" => Ok(self.execute_dispatch(&args).await),

            "cancel" => Ok(self.execute_dispatch_cancel(&args).await),

            "search" => {
                let query = match args.query.filter(|q| !q.trim().is_empty()) {
                    Some(q) => q,
                    None => {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            RESEARCH,
                            "INVALID_ARGS",
                            "query required",
                        )))
                    }
                };
                let mode = match mode(args.mode.as_deref()) {
                    Ok(m) => m,
                    Err(e) => {
                        return Ok(ToolResult::ok(envelope_err(
                            "research",
                            RESEARCH,
                            "INVALID_ARGS",
                            e,
                        )))
                    }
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
                    Err(e) => ToolResult::ok(envelope_err(
                        "research",
                        RESEARCH,
                        "UPSTREAM",
                        e.to_string(),
                    )),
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
mod tests;
