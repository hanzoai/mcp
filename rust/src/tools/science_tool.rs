//! `science` — the one tool for Hanzo's Science stack (HIP-0300 / HIP-1403).
//!
//! Every build, test, benchmark, eval, training and model run starts at
//! `POST /v1/science/runs`; cloud names the machine and says why a run waits.
//! Evidence, artifacts, candidates, compare and correlate stay on `/v1/research`.

use anyhow::Result;
use async_trait::async_trait;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{attribution, envelope_err, envelope_ok, no_verb, refused};
use crate::context::Ctx;
use crate::hanzo_api::HanzoApi;
use crate::{MCPTool, ToolResult};

const RUNS_PATH: &str = "/v1/science/runs";
const MACHINES_PATH: &str = "/v1/science/machines";
const STUDIES_PATH: &str = "/v1/science/studies";
const HYPOTHESES_PATH: &str = "/v1/science/hypotheses";

const ACTIONS: &[&str] = &[
    "run",
    "runs",
    "status",
    "cancel",
    "machines",
    "studies",
    "hypotheses",
    "ledger",
    "artifacts",
    "candidates",
    "compare",
    "correlate",
];
const KINDS: &[&str] = &["build", "test", "bench", "eval", "train", "serve"];

/// Words the `research` tool or another surface used, and the action that does it now.
const MEANT: &[(&str, &str)] = &[
    (
        "jobs",
        "use `runs` to list, `run` to start, `cancel` to stop",
    ),
    ("queue", "use `runs`"),
    ("dispatch", "use `run`"),
    ("submit", "use `run`"),
    ("schedule", "use `run`"),
    (
        "start",
        "use `run` to start work, `ledger` to record a result",
    ),
    ("scientists", "use `correlate`"),
    ("live", "use `runs` and `machines`"),
    ("who", "use `runs` and `machines`"),
    ("fleet", "use `machines`"),
    ("workers", "use `machines`"),
    ("get", "use `status`"),
    ("show", "use `status`"),
    ("watch", "use `status`"),
    ("list", "use `runs`"),
    ("study", "use `studies`"),
    ("hypothesis", "use `hypotheses`"),
    ("artifact", "use `artifacts`"),
    ("candidate", "use `candidates`"),
    ("leaderboard", "use `correlate`"),
    ("compare_agents", "use `correlate`"),
    ("evidence", "use `ledger`"),
    ("search", "use the `research` tool"),
    ("lineage", "use the `hanzo` tool, resource `research`"),
    ("evaluations", "use the `hanzo` tool, resource `research`"),
    ("replicate", "use the `hanzo` tool, resource `research`"),
    (
        "release_status",
        "use the `hanzo` tool, resource `research`",
    ),
];

const CANDIDATES_VERBS: &[&str] = &["list", "frontier", "create", "qualify", "retract"];
const CANDIDATES_MEANT: &[(&str, &str)] = &[("ls", "use `list`"), ("propose", "use `create`")];

/// Where an action word sent to the `research` tool lives, in a few words.
pub(crate) fn moved(word: &str) -> String {
    if ACTIONS.contains(&word) {
        return format!("`{word}` is an action of the `science` tool");
    }
    match MEANT.iter().find(|(w, _)| *w == word) {
        Some((_, hint)) => format!("`{word}` moved to the `science` tool: {hint}"),
        None => "actions are on the `science` tool".to_string(),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ScienceArgs {
    action: Option<String>,
    subaction: Option<String>,
    id: Option<String>,
    run_id: Option<String>,
    // action=run
    kind: Option<String>,
    command: Option<String>,
    target: Option<String>,
    required_backend: Option<String>,
    memory_gb: Option<Value>,
    timeout_seconds: Option<Value>,
    artifact_paths: Option<Value>,
    repo: Option<String>,
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    study_id: Option<String>,
    candidate_id: Option<String>,
    hypothesis_id: Option<String>,
    idempotency_key: Option<String>,
    reason: Option<String>,
    // filters
    benchmark: Option<String>,
    system: Option<String>,
    study: Option<String>,
    completion: Option<String>,
    project: Option<String>,
    agent_model: Option<String>,
    agent_harness: Option<String>,
    mcp_client: Option<String>,
    experiment_group: Option<String>,
    // correlate
    baseline_model: Option<String>,
    baseline_harness: Option<String>,
    metric: Option<String>,
    category: Option<String>,
    source: Option<String>,
    // candidates and compare
    family: Option<String>,
    frontier: Option<bool>,
    baseline: Option<String>,
    candidate: Option<String>,
    // artifacts
    sha256: Option<String>,
    artifact_format: Option<String>,
    content_b64: Option<String>,
    git_sha: Option<String>,
    since: Option<String>,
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

/// `{count, data}` for a list answer, as `hanzo science machines` prints it.
fn counted(body: &Value, keys: &[&str]) -> Value {
    let rows: Vec<Value> = match body {
        Value::Array(rows) => rows.clone(),
        Value::Object(obj) => keys
            .iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_array).cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    json!({ "count": rows.len(), "data": rows })
}

fn apply_limit(mut body: Value, limit: Option<usize>) -> Value {
    let Some(lim) = limit else {
        return body;
    };
    const KEYS: &[&str] = &[
        "runs",
        "studies",
        "hypotheses",
        "machines",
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
                        for k in ["runs", "studies", "hypotheses", "evidence", "items"] {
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

#[derive(Debug, Clone, Default)]
struct AgentProvenance {
    agent_model: Option<String>,
    agent_harness: Option<String>,
    agent_host: Option<String>,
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
    args: &ScienceArgs,
    ctx: &Ctx,
    home_dir: Option<&std::path::Path>,
) -> AgentProvenance {
    let mcp_client = non_empty(&args.mcp_client)
        .map(str::to_string)
        .or_else(|| ctx.client_info().map(str::to_string))
        .or_else(|| env_non_empty(&["HANZO_MCP_CLIENT"]))
        .unwrap_or_else(|| format!("hanzo-mcp@{}", env!("CARGO_PKG_VERSION")));

    let agent_harness = non_empty(&args.agent_harness)
        .and_then(attribution::canonicalize_harness)
        .or_else(|| {
            env_non_empty(&[
                "HANZO_AGENT_HARNESS",
                "AGENT_HARNESS",
                "HANZO_SCIENTIST_HARNESS",
            ])
            .as_deref()
            .and_then(attribution::canonicalize_harness)
        })
        .or_else(|| {
            ctx.client_info()
                .and_then(attribution::canonicalize_harness)
        })
        .or_else(|| non_empty(&args.mcp_client).and_then(attribution::canonicalize_harness))
        .or_else(attribution::detect_harness_from_session_env);

    let agent_model = non_empty(&args.agent_model)
        .and_then(attribution::canonicalize_model)
        .or_else(|| {
            env_non_empty(&["HANZO_AGENT_MODEL", "AGENT_MODEL", "HANZO_SCIENTIST_MODEL"])
                .as_deref()
                .and_then(attribution::canonicalize_model)
        })
        .or_else(|| {
            agent_harness
                .as_deref()
                .and_then(attribution::detect_model_from_harness_env)
        })
        .or_else(|| {
            agent_harness
                .as_deref()
                .and_then(|h| attribution::detect_model_from_local_config(h, home_dir))
        });

    let agent_host = env_non_empty(&["HANZO_AGENT_HOST", "HANZO_SCIENTIST_HOST"])
        .as_deref()
        .and_then(attribution::sanitize_host)
        .or_else(attribution::detect_hostname);

    let experiment_group = non_empty(&args.experiment_group)
        .map(str::to_string)
        .or_else(|| env_non_empty(&["HANZO_EXPERIMENT_GROUP"]));
    AgentProvenance {
        agent_model,
        agent_harness,
        agent_host,
        mcp_client,
        experiment_group,
    }
}

fn resolve_provenance(args: &ScienceArgs, ctx: &Ctx) -> AgentProvenance {
    resolve_provenance_with_home(args, ctx, dirs::home_dir().as_deref())
}

fn stamp_provenance_obj(obj: &mut Map<String, Value>, prov: &AgentProvenance) {
    let is_missing = |m: &Map<String, Value>, k: &str| {
        m.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .map(|s| {
                s.is_empty()
                    || s.eq_ignore_ascii_case("unknown")
                    || s.eq_ignore_ascii_case("unattributed")
            })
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

/// The run id as one path segment; `.` and `..` are not ids.
fn run_id(args: &ScienceArgs) -> std::result::Result<&str, String> {
    let id = non_empty(&args.id)
        .or_else(|| non_empty(&args.run_id))
        .ok_or("id required")?;
    let clean = id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        && !id.chars().all(|c| c == '.');
    if clean {
        Ok(id)
    } else {
        Err(format!("invalid run id {id:?}"))
    }
}

/// The body `POST /v1/science/runs` takes: `body`, overlaid with the named
/// arguments, always dispatched.
fn run_payload(args: &ScienceArgs, prov: &AgentProvenance) -> std::result::Result<Value, String> {
    let mut run = match &args.body {
        None => Map::new(),
        Some(Value::Object(body)) => body.clone(),
        Some(_) => return Err("body must be an object".into()),
    };
    for (field, value) in [
        ("kind", &args.kind),
        ("command", &args.command),
        ("target", &args.target),
        ("required_backend", &args.required_backend),
        ("repo", &args.repo),
        ("ref", &args.git_ref),
        ("study_id", &args.study_id),
        ("benchmark_id", &args.benchmark),
        ("candidate_id", &args.candidate_id),
        ("hypothesis_id", &args.hypothesis_id),
        ("run_id", &args.run_id),
        ("system", &args.system),
        ("idempotency_key", &args.idempotency_key),
    ] {
        if let Some(value) = non_empty(value) {
            run.insert(field.into(), json!(value));
        }
    }
    for (field, value) in [
        ("memory_gb", &args.memory_gb),
        ("timeout_seconds", &args.timeout_seconds),
        ("artifact_paths", &args.artifact_paths),
    ] {
        if let Some(value) = value {
            run.insert(field.into(), value.clone());
        }
    }
    let kind = run.get("kind").and_then(Value::as_str).unwrap_or("");
    if !KINDS.contains(&kind) {
        return Err(format!("kind must be one of: {}", KINDS.join(", ")));
    }
    if run
        .get("command")
        .and_then(Value::as_str)
        .is_none_or(|c| c.trim().is_empty())
    {
        return Err("command required".into());
    }
    for field in ["memory_gb", "timeout_seconds"] {
        if run
            .get(field)
            .is_some_and(|v| v.as_u64().is_none_or(|n| n == 0))
        {
            return Err(format!("{field} must be a positive integer"));
        }
    }
    stamp_provenance_obj(&mut run, prov);
    run.insert("dispatch".into(), json!(true));
    Ok(Value::Object(run))
}

pub struct ScienceTool {
    api: HanzoApi,
}

impl ScienceTool {
    pub fn new() -> Self {
        Self {
            api: HanzoApi::from_env(),
        }
    }

    pub fn with_api(api: HanzoApi) -> Self {
        Self { api }
    }

    pub fn schema() -> Value {
        let text = |about: &str| json!({ "type": "string", "description": about });
        let whole = |about: &str| json!({ "type": "integer", "minimum": 1, "description": about });
        let properties: Map<String, Value> = [
            ("action", json!({ "type": "string", "enum": ACTIONS, "default": "runs",
                "description": "run (start a build, test, bench, eval, train or serve), runs, status, cancel, machines, studies, hypotheses, ledger, artifacts, candidates, compare, correlate" })),
            ("subaction", text("candidates: list (default), frontier, create, qualify, retract")),
            ("id", text("Run id (status, cancel), or a study, hypothesis, candidate or artifact run id")),
            ("run_id", text("Run id; on run, the id to record under")),
            ("kind", text("run: build, test, bench, eval, train or serve. runs: filter. artifacts: artifact kind")),
            ("command", text("run: the command to execute")),
            ("target", text("run: device id or machine name; cloud resolves it")),
            ("required_backend", text("run: CPU, CUDA, NVFP4, METAL, ROCM or VULKAN")),
            ("memory_gb", whole("run: memory needed, whole GiB")),
            ("timeout_seconds", whole("run: longest execution")),
            ("artifact_paths", json!({ "type": "array", "items": { "type": "string" }, "description": "run: workspace files kept as artifacts" })),
            ("repo", text("run: repository")),
            ("ref", text("run: branch, tag or commit")),
            ("study_id", text("run: study it belongs to")),
            ("benchmark", text("Benchmark id (needed to run a bench or eval; filters runs, ledger, candidates)")),
            ("candidate_id", text("run: model candidate measured")),
            ("hypothesis_id", text("run: pre-registered hypothesis it tests")),
            ("idempotency_key", text("Makes a repeated write one write")),
            ("reason", text("cancel: why")),
            ("system", text("System under test")),
            ("study", text("Filter by study")),
            ("completion", json!({ "type": "string", "enum": ["complete", "partial", "inconsistent", "unknown"] })),
            ("project", text("Project sub-scope")),
            ("agent_model", text("Model that did the work; detected when omitted on writes, a filter on reads")),
            ("agent_harness", text("Harness that did the work; detected when omitted on writes, a filter on reads")),
            ("mcp_client", text("MCP client identity")),
            ("experiment_group", text("Group tying head-to-head runs together")),
            ("baseline_model", text("correlate: baseline agent_model")),
            ("baseline_harness", text("correlate: baseline agent_harness")),
            ("metric", text("correlate: metric to rank by")),
            ("category", text("correlate: measure category")),
            ("source", json!({ "type": "string", "enum": ["all", "runs", "experiments"], "description": "correlate: record source" })),
            ("family", text("candidates: model family")),
            ("frontier", json!({ "type": "boolean", "description": "candidates: the frontier only" })),
            ("baseline", text("compare: baseline run id")),
            ("candidate", text("compare: candidate run id")),
            ("sha256", text("artifacts: content address to read")),
            ("artifact_format", json!({ "type": "string", "enum": ["auto", "receipt", "base64"], "description": "artifacts: how to answer a read; bytes are verified first" })),
            ("content_b64", text("artifacts: private bytes to upload, up to 16 MiB decoded")),
            ("git_sha", text("artifacts: producing commit")),
            ("since", text("artifacts: Unix seconds")),
            ("limit", whole("Most items to return")),
            ("body", json!({ "type": "object", "description": "run: further fields. studies, hypotheses, ledger, candidates: the record to write" })),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        json!({
            "name": "science",
            "description": "Hanzo Science: run every build, test, benchmark, eval, training and model serve on the fleet (a waiting run says why), and read or write studies, hypotheses, the evidence ledger, artifacts, candidates, compare and correlate.",
            "inputSchema": { "type": "object", "properties": properties }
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
        self.send(action, method, path, body, idempotency_key, Vec::new())
            .await
    }

    async fn send(
        &self,
        action: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
        idempotency_key: Option<&str>,
        mut headers: Vec<(&str, String)>,
    ) -> ToolResult {
        if let Some(key) = idempotency_key.filter(|_| method != Method::GET) {
            headers.push(("Idempotency-Key", key.to_string()));
        }
        match self.api.call(method, path, body, &headers).await {
            Ok(answer) => ToolResult::ok(envelope_ok("science", action, answer.body)),
            Err(e) => refused("science", action, &e).unwrap_or_else(|| {
                ToolResult::ok(envelope_err("science", action, "UPSTREAM", e.to_string()))
            }),
        }
    }

    /// `GET` a list and keep at most `limit` of its rows.
    async fn list(
        &self,
        action: &str,
        path: &str,
        query: Vec<(&str, String)>,
        limit: Option<usize>,
    ) -> ToolResult {
        match self
            .api
            .call(Method::GET, &with_query(path, &query), None, &[])
            .await
        {
            Ok(answer) => ToolResult::ok(envelope_ok(
                "science",
                action,
                apply_limit(answer.body, limit),
            )),
            Err(e) => refused("science", action, &e).unwrap_or_else(|| {
                ToolResult::ok(envelope_err("science", action, "UPSTREAM", e.to_string()))
            }),
        }
    }

    async fn execute_run(&self, args: &ScienceArgs, prov: &AgentProvenance) -> ToolResult {
        match run_payload(args, prov) {
            Ok(run) => {
                let key = run
                    .get("idempotency_key")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let headers = Self::provenance_headers(prov);
                self.send(
                    "run",
                    Method::POST,
                    RUNS_PATH,
                    Some(run),
                    key.as_deref(),
                    headers,
                )
                .await
            }
            Err(msg) => ToolResult::ok(envelope_err("science", "run", "INVALID_ARGS", msg)),
        }
    }

    async fn execute_status(&self, args: &ScienceArgs) -> ToolResult {
        match run_id(args) {
            Ok(id) => {
                let path = format!("{RUNS_PATH}/{}", encode_component(id));
                self.call_json("status", Method::GET, &path, None, None)
                    .await
            }
            Err(msg) => ToolResult::ok(envelope_err("science", "status", "INVALID_ARGS", msg)),
        }
    }

    async fn execute_cancel(&self, args: &ScienceArgs) -> ToolResult {
        match run_id(args) {
            Ok(id) => {
                let path = format!("{RUNS_PATH}/{}/cancel", encode_component(id));
                let body = match non_empty(&args.reason) {
                    Some(reason) => json!({ "reason": reason }),
                    None => json!({}),
                };
                self.call_json(
                    "cancel",
                    Method::POST,
                    &path,
                    Some(body),
                    non_empty(&args.idempotency_key),
                )
                .await
            }
            Err(msg) => ToolResult::ok(envelope_err("science", "cancel", "INVALID_ARGS", msg)),
        }
    }

    async fn execute_machines(&self, args: &ScienceArgs) -> ToolResult {
        match self.api.call(Method::GET, MACHINES_PATH, None, &[]).await {
            Ok(answer) => {
                let body = apply_limit(answer.body, args.limit);
                ToolResult::ok(envelope_ok(
                    "science",
                    "machines",
                    counted(&body, &["machines", "data"]),
                ))
            }
            Err(e) => refused("science", "machines", &e).unwrap_or_else(|| {
                ToolResult::ok(envelope_err(
                    "science",
                    "machines",
                    "UPSTREAM",
                    e.to_string(),
                ))
            }),
        }
    }

    /// `studies` and `hypotheses`: a `body` writes one, without it they are listed.
    async fn execute_register(
        &self,
        action: &str,
        path: &str,
        args: &ScienceArgs,
        prov: &AgentProvenance,
    ) -> ToolResult {
        if let Some(body) = args.body.clone() {
            let headers = Self::provenance_headers(prov);
            let key = non_empty(&args.idempotency_key);
            return self
                .send(action, Method::POST, path, Some(body), key, headers)
                .await;
        }
        let query = non_empty(&args.id)
            .map(|id| ("id", id.to_string()))
            .into_iter()
            .collect();
        self.list(action, path, query, args.limit).await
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

    async fn execute_candidates(&self, args: &ScienceArgs) -> ToolResult {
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
                        .call_json(
                            "candidates",
                            Method::POST,
                            "/v1/research/candidates",
                            args.body.clone(),
                            idem,
                        )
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
                self.call_json("candidates", Method::GET, &path, None, None)
                    .await
            }

            "frontier" => {
                let path = with_query("/v1/research/candidates/frontier", &cparams);
                self.call_json("candidates", Method::GET, &path, None, None)
                    .await
            }

            "create" => {
                let Some(payload) = args.body.clone().filter(|v| v.is_object()) else {
                    return ToolResult::ok(envelope_err(
                        "science",
                        "candidates",
                        "INVALID_ARGS",
                        "body object required for candidates create",
                    ));
                };
                self.call_json(
                    "candidates",
                    Method::POST,
                    "/v1/research/candidates",
                    Some(payload),
                    idem,
                )
                .await
            }

            "qualify" | "retract" => {
                let Some(id) = non_empty(&args.id) else {
                    return ToolResult::ok(envelope_err(
                        "science",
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
                "science",
                "candidates",
                "INVALID_ARGS",
                no_verb("candidates", other, CANDIDATES_VERBS, CANDIDATES_MEANT),
            )),
        }
    }

    async fn execute_correlate(&self, args: &ScienceArgs) -> ToolResult {
        let mut q: Vec<(&str, String)> = Vec::new();
        for (k, v) in [
            ("project", non_empty(&args.project)),
            ("experiment_group", non_empty(&args.experiment_group)),
            ("benchmark", non_empty(&args.benchmark)),
            (
                "study",
                non_empty(&args.study).or_else(|| non_empty(&args.study_id)),
            ),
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

    async fn execute_compare(&self, args: &ScienceArgs) -> ToolResult {
        let a = non_empty(&args.baseline);
        let b = non_empty(&args.candidate);

        let (Some(a), Some(b)) = (a, b) else {
            return ToolResult::ok(envelope_err(
                "science",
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
}

impl Default for ScienceTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for ScienceTool {
    fn name(&self) -> &str {
        "science"
    }
    fn description(&self) -> &str {
        "Hanzo Science: fleet runs, studies, hypotheses, evidence, artifacts, candidates, compare and correlate"
    }
    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }
    async fn execute(&self, params: Value) -> Result<ToolResult> {
        self.execute_with(params, &Ctx::default()).await
    }
    async fn execute_with(&self, params: Value, ctx: &Ctx) -> Result<ToolResult> {
        let args: ScienceArgs = match serde_json::from_value(params) {
            Ok(a) => a,
            Err(e) => {
                return Ok(ToolResult::ok(envelope_err(
                    "science",
                    "parse",
                    "INVALID_ARGS",
                    e.to_string(),
                )))
            }
        };
        let action = non_empty(&args.action).unwrap_or("runs").to_lowercase();

        if let Err(msg) = self.api.require_key() {
            return Ok(ToolResult::ok(envelope_err(
                "science",
                &action,
                "NO_API_KEY",
                msg,
            )));
        }
        if args.limit == Some(0) {
            return Ok(ToolResult::ok(envelope_err(
                "science",
                &action,
                "INVALID_ARGS",
                "limit must be >= 1",
            )));
        }

        let prov = resolve_provenance(&args, ctx);

        let mut qparams: Vec<(&str, String)> = Vec::new();
        for (key, value) in [
            ("id", &args.id),
            ("benchmark", &args.benchmark),
            ("system", &args.system),
            ("completion", &args.completion),
            ("project", &args.project),
            ("agent_model", &args.agent_model),
            ("agent_harness", &args.agent_harness),
            ("mcp_client", &args.mcp_client),
            ("experiment_group", &args.experiment_group),
        ] {
            if let Some(v) = non_empty(value) {
                qparams.push((key, v.to_string()));
            }
        }
        if let Some(v) = non_empty(&args.study).or_else(|| non_empty(&args.study_id)) {
            qparams.push(("study", v.to_string()));
        }

        match action.as_str() {
            "run" => Ok(self.execute_run(&args, &prov).await),
            "runs" => {
                let mut q = qparams;
                for (key, value) in [("candidate", &args.candidate_id), ("kind", &args.kind)] {
                    if let Some(v) = non_empty(value) {
                        q.push((key, v.to_string()));
                    }
                }
                if let Some(limit) = args.limit {
                    q.push(("limit", limit.to_string()));
                }
                Ok(self.list("runs", RUNS_PATH, q, args.limit).await)
            }
            "status" => Ok(self.execute_status(&args).await),
            "cancel" => Ok(self.execute_cancel(&args).await),
            "machines" => Ok(self.execute_machines(&args).await),
            "studies" => Ok(self
                .execute_register("studies", STUDIES_PATH, &args, &prov)
                .await),
            "hypotheses" => Ok(self
                .execute_register("hypotheses", HYPOTHESES_PATH, &args, &prov)
                .await),

            "ledger" => {
                if let Some(payload) = args.body.clone() {
                    Ok(
                        match self.api.post("/v1/research/evidence", payload).await {
                            Ok(b) => ToolResult::ok(envelope_ok("science", "ledger", b)),
                            Err(e) => ToolResult::ok(envelope_err(
                                "science",
                                "ledger",
                                "UPSTREAM",
                                e.to_string(),
                            )),
                        },
                    )
                } else {
                    let mut q = qparams;
                    if let Some(lim) = args.limit {
                        q.push(("limit", lim.to_string()));
                    }
                    Ok(match self.api.get("/v1/research/evidence", &q).await {
                        Ok(b) => ToolResult::ok(envelope_ok(
                            "science",
                            "ledger",
                            apply_limit(b, args.limit),
                        )),
                        Err(e) => refused("science", "ledger", &e).unwrap_or_else(|| {
                            ToolResult::ok(envelope_err(
                                "science",
                                "ledger",
                                "UPSTREAM",
                                e.to_string(),
                            ))
                        }),
                    })
                }
            }

            "artifacts" => {
                if let Some(b64) = args.content_b64.clone() {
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
                            Ok(b) => ToolResult::ok(envelope_ok("science", "artifacts", b)),
                            Err(e) => ToolResult::ok(envelope_err(
                                "science",
                                "artifacts",
                                "UPSTREAM",
                                e.to_string(),
                            )),
                        },
                    )
                } else if let Some(sha) = args.sha256.clone().filter(|s| !s.is_empty()) {
                    let format = args.artifact_format.as_deref().unwrap_or("auto");
                    Ok(
                        match self
                            .api
                            .research_artifact(&sha, format, args.project.as_deref())
                            .await
                        {
                            Ok(b) => ToolResult::ok(envelope_ok("science", "artifacts", b)),
                            Err(e) => ToolResult::ok(envelope_err(
                                "science",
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
                                "science",
                                "artifacts",
                                "INVALID_ARGS",
                                "artifact since expects Unix seconds",
                            )));
                        }
                        filter.push(("since", unix.to_owned()));
                    }
                    if args.limit.is_some_and(|n| n < 1) {
                        return Ok(ToolResult::ok(envelope_err(
                            "science",
                            "artifacts",
                            "INVALID_ARGS",
                            "artifact limit must be positive",
                        )));
                    }
                    let mut reply = match self.api.get("/v1/research/artifacts", &filter).await {
                        Ok(reply) => reply,
                        Err(e) => {
                            return Ok(ToolResult::ok(envelope_err(
                                "science",
                                "artifacts",
                                "UPSTREAM",
                                e.to_string(),
                            )))
                        }
                    };
                    let Some(rows) = reply.get_mut("data").and_then(Value::as_array_mut) else {
                        return Ok(ToolResult::ok(envelope_err(
                            "science",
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
                            "science",
                            "artifacts",
                            "UPSTREAM",
                            "artifact listing crossed requested scope",
                        )));
                    }
                    if let Some(limit) = args.limit {
                        rows.truncate(limit as usize);
                    }
                    Ok(ToolResult::ok(envelope_ok("science", "artifacts", reply)))
                }
            }

            "candidates" => Ok(self.execute_candidates(&args).await),
            "compare" => Ok(self.execute_compare(&args).await),
            "correlate" => Ok(self.execute_correlate(&args).await),

            _ => Ok(ToolResult::ok(envelope_err(
                "science",
                &action,
                "INVALID_ARGS",
                no_verb("science", &action, ACTIONS, MEANT),
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn api_tool(base: &str) -> ScienceTool {
        ScienceTool::with_api(crate::hanzo_api::HanzoApi::with(
            base.to_string(),
            Some("sk-test".into()),
            None,
            None,
        ))
    }

    #[tokio::test]
    async fn artifact_diary_exact_filter_and_limit() {
        let (base, seen) = serve_paths(|_| {
            (
                200,
                json!({"total":2,"data":[
                    {"run_id":"a/b","project":"one"},{"run_id":"a/b","project":"one"}
                ]}),
            )
        })
        .await;
        let reply = api_tool(&base)
            .execute(json!({"action":"artifacts","run_id":"a/b",
            "project":"one","since":"123","limit":1}))
            .await
            .unwrap()
            .content;
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["data"]["total"], 2);
        assert_eq!(reply["data"]["data"].as_array().unwrap().len(), 1);
        let path = &seen.lock().unwrap()[0];
        assert!(
            path.contains("run=a%2Fb")
                && path.contains("project=one")
                && path.contains("since=123")
        );
    }

    #[tokio::test]
    async fn artifact_diary_refuses_unscoped_upstream_data() {
        let (base, _) = serve_paths(|_| {
            (
                200,
                json!({"data":[{"run_id":"elsewhere","project":"them"}]}),
            )
        })
        .await;
        for mut filter in [
            json!({"run_id":"mine"}),
            json!({"project":"us"}),
            json!({"since":"x"}),
            json!({"limit":-2}),
        ] {
            filter["action"] = json!("artifacts");
            let reply = api_tool(&base).execute(filter).await.unwrap().content;
            assert_eq!(reply["ok"], false);
            assert!(!reply.to_string().contains("elsewhere"));
        }
    }

    // Synthetic bytes only. A successful response can still be the wrong receipt.
    async fn proof_server(
        status: u16,
        answer: Value,
    ) -> (ScienceTool, tokio::task::JoinHandle<(String, Value)>) {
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

    async fn artifact_reply(status: u16, body: &[u8], len: Option<usize>) -> ScienceTool {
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
            assert!(request
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-test"));
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                len.unwrap_or(body.len())
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
        });
        t
    }

    #[tokio::test]
    async fn artifact_binary_and_line_oriented_bytes_roundtrip() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use sha2::{Digest, Sha256};
        for bytes in [
            b"{\"a\":1}\n{\"b\":2}\n".as_slice(),
            b"\0\xff\x01",
            b"execution.log\n",
        ] {
            let tool = artifact_reply(200, bytes, None).await;
            let sha = format!("{:x}", Sha256::digest(bytes));
            let answer = tool
                .execute(json!({"action":"artifacts","sha256":format!("sha256:{sha}")}))
                .await
                .unwrap()
                .content;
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
            let answer = tool
                .execute(json!({"action":"artifacts","sha256":sha,"artifact_format":mode}))
                .await
                .unwrap()
                .content;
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
        for args in [
            json!({"sha256":"../../models"}),
            json!({"sha256":sha,"artifact_format":"raw"}),
        ] {
            let mut arg = args;
            arg["action"] = json!("artifacts");
            assert_eq!(t.execute(arg).await.unwrap().content["ok"], false);
        }
        assert!(seen.lock().unwrap().is_empty());
        for (status, len) in [
            (200, None),
            (206, None),
            (401, None),
            (404, None),
            (200, Some(16 * 1024 * 1024 + 1)),
        ] {
            let tool = artifact_reply(status, b"do-not-leak", len).await;
            let answer = tool
                .execute(json!({"action":"artifacts","sha256":sha}))
                .await
                .unwrap()
                .content;
            assert_eq!(answer["ok"], false);
            assert!(!answer.to_string().contains("do-not-leak"));
        }
    }
}
