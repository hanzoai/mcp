//! Hanzo Cloud Tracker work-item tools (HIP-0300).
//!
//! TrackerTool accepts an explicit Hanzo Team workspace slug. It uses the Team
//! account RPC and the selected workspace's ZAP socket. No selection is inferred.
//! Requests without a workspace retain the legacy org endpoints below.
//!
//!   tracker_boards  GET   /v1/task/projects                    the org's boards
//!   tracker_issues  GET   /v1/task/projects/{key}/issues       ?status&kind&source&repo
//!   tracker_create  POST  /v1/task/projects/{key}/issues       open a work item
//!   tracker_update  PATCH /v1/task/projects/{key}/issues/{num} move / assign / link

#[path = "tracker_team.rs"]
mod team;

use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{envelope_err, envelope_ok};
use crate::hanzo_api::{HanzoApi, NO_KEY};
use crate::{MCPTool, ToolResult};

fn require_key(api: &HanzoApi, tool: &'static str, action: &'static str) -> Option<Result<ToolResult>> {
    if api.has_key() {
        None
    } else {
        Some(Ok(ToolResult::ok(envelope_err(
            tool,
            action,
            "NO_API_KEY",
            NO_KEY,
        ))))
    }
}

fn respond(tool: &'static str, action: &'static str, result: Result<Value>) -> Result<ToolResult> {
    Ok(match result {
        Ok(body) => ToolResult::ok(envelope_ok(tool, action, body)),
        Err(e) => ToolResult::ok(envelope_err(tool, action, "UPSTREAM", e.to_string())),
    })
}

fn issues_path(key: &str) -> String {
    format!("/v1/task/projects/{}/issues", key.trim())
}

fn env_hanzo_org() -> Option<String> {
    std::env::var("HANZO_ORG")
        .ok()
        .map(|o| o.trim().to_string())
        .filter(|o| !o.is_empty())
}

fn anchor(session: Option<&str>, ext_ref: Option<&str>) -> Option<String> {
    if let Some(s) = session.filter(|s| !s.trim().is_empty()) {
        Some(format!("session:{}", s.trim()))
    } else {
        ext_ref.filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_string())
    }
}

// ---------------------------------------------------------------------------
// tracker_boards → GET /v1/tracker/projects
// ---------------------------------------------------------------------------

pub struct TrackerBoardsTool {
    api: HanzoApi,
}

impl TrackerBoardsTool {
    pub fn new() -> Self {
        Self { api: HanzoApi::from_env() }
    }
    pub fn schema() -> Value {
        json!({
            "name": "tracker_boards",
            "description": "List the work-item boards in your org. Returns [{id,org,key,name,description,createdAt,updatedAt}]. The `key` is what every other tracker tool takes — call this first when you do not know it. A board's issues are identified KEY-1, KEY-2, …",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        })
    }
}

impl Default for TrackerBoardsTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for TrackerBoardsTool {
    fn name(&self) -> &str {
        "tracker_boards"
    }
    fn description(&self) -> &str {
        "List the work-item boards in your org."
    }
    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }
    async fn execute(&self, _params: Value) -> Result<ToolResult> {
        if let Some(err) = require_key(&self.api, "tracker_boards", "list") {
            return err;
        }
        let res = match self.api.get("/v1/task/projects", &[]).await {
            Ok(body) => Ok(body),
            Err(e) if super::task_fallback::is_factory_unavailable(&e.to_string()) => {
                if let Some(tok) = self.api.key() {
                    let org = env_hanzo_org();
                    match super::task_fallback::list_projects(
                        crate::hanzo_api::shared_http_client_ref(),
                        self.api.base_url(),
                        &tok,
                        org.as_deref(),
                    )
                    .await
                    {
                        Ok(Some(boards)) => Ok(Value::Array(boards)),
                        Ok(None) => Err(e),
                        Err(msg) => Err(anyhow::anyhow!(msg)),
                    }
                } else {
                    Err(e)
                }
            }
            Err(e) => Err(e),
        };
        respond("tracker_boards", "list", res)
    }
}

// ---------------------------------------------------------------------------
// tracker_issues → GET /v1/tracker/projects/{key}/issues
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct TrackerIssuesArgs {
    key: Option<String>,
    status: Option<String>,
    kind: Option<String>,
    source: Option<String>,
    repo: Option<String>,
}

pub struct TrackerIssuesTool {
    api: HanzoApi,
}

impl TrackerIssuesTool {
    pub fn new() -> Self {
        Self { api: HanzoApi::from_env() }
    }
    pub fn schema() -> Value {
        json!({
            "name": "tracker_issues",
            "description": "List a board's work items. Returns [{id,identifier,projectKey,number,kind,source,repo,extRef,title,description,status,priority,assignee,labels,createdAt,updatedAt}]. Filters are AND-ed and each is a closed set — an unknown value is refused rather than silently returning an empty board. Use source=agent to see only work agents opened; an item's extRef `session:<id>` names the agent session behind it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Board key, e.g. ENG (from tracker_boards)" },
                    "status": { "type": "string", "enum": ["backlog", "todo", "in_progress", "done", "canceled"], "description": "Board column" },
                    "kind": { "type": "string", "enum": ["issue", "pr", "epic"], "description": "What the item is" },
                    "source": { "type": "string", "enum": ["team", "git", "crm", "helpdesk", "cms", "agent"], "description": "Which surface opened it" },
                    "repo": { "type": "string", "description": "Only items bound to this git repository" }
                },
                "required": ["key"]
            }
        })
    }
}

impl Default for TrackerIssuesTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for TrackerIssuesTool {
    fn name(&self) -> &str {
        "tracker_issues"
    }
    fn description(&self) -> &str {
        "List a board's work items."
    }
    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }
    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let args: TrackerIssuesArgs = serde_json::from_value(params)?;
        let key = match args.key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => k,
            None => return Ok(ToolResult::ok(envelope_err("tracker_issues", "list", "INVALID_ARGS", "key required"))),
        };

        if let Some(err) = require_key(&self.api, "tracker_issues", "list") {
            return err;
        }

        let mut query: Vec<(&str, String)> = Vec::new();
        let mut fallback_params = Map::new();
        fallback_params.insert("key".into(), json!(key));
        if let Some(s) = args.status {
            fallback_params.insert("status".into(), json!(s));
            query.push(("status", s));
        }
        if let Some(k) = args.kind {
            fallback_params.insert("kind".into(), json!(k));
            query.push(("kind", k));
        }
        if let Some(s) = args.source {
            fallback_params.insert("source".into(), json!(s));
            query.push(("source", s));
        }
        if let Some(r) = args.repo {
            fallback_params.insert("repo".into(), json!(r));
            query.push(("repo", r));
        }

        let path = issues_path(key);
        let res = match self.api.get(&path, &query).await {
            Ok(body) => Ok(body),
            Err(e) if super::task_fallback::is_factory_unavailable(&e.to_string()) => {
                if let Some(tok) = self.api.key() {
                    let org = env_hanzo_org();
                    match super::task_fallback::list_issues(
                        crate::hanzo_api::shared_http_client_ref(),
                        self.api.base_url(),
                        &tok,
                        org.as_deref(),
                        &fallback_params,
                    )
                    .await
                    {
                        Ok(Some(issues)) => Ok(Value::Array(issues)),
                        Ok(None) => Err(e),
                        Err(msg) => Err(anyhow::anyhow!(msg)),
                    }
                } else {
                    Err(e)
                }
            }
            Err(e) => Err(e),
        };
        respond("tracker_issues", "list", res)
    }
}

// ---------------------------------------------------------------------------
// tracker_create → POST /v1/tracker/projects/{key}/issues
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct TrackerCreateArgs {
    key: Option<String>,
    title: Option<String>,
    description: Option<String>,
    status: Option<String>,
    priority: Option<String>,
    assignee: Option<String>,
    labels: Option<Vec<String>>,
    kind: Option<String>,
    source: Option<String>,
    repo: Option<String>,
    session: Option<String>,
    #[serde(alias = "extRef")]
    ext_ref: Option<String>,
}

pub struct TrackerCreateTool {
    api: HanzoApi,
}

impl TrackerCreateTool {
    pub fn new() -> Self {
        Self { api: HanzoApi::from_env() }
    }
    pub fn schema() -> Value {
        json!({
            "name": "tracker_create",
            "description": "Open a work item on a board — this is how you put your work somewhere a human can see it. Returns the created issue including its identifier (KEY-N). `source` defaults to agent, because a work item opened through this tool WAS opened by an agent and the board filters on that. Pass `session` with your agent-session id to link the item to the run doing it; its live status then shows on the board.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Board key, e.g. ENG (from tracker_boards)" },
                    "title": { "type": "string", "description": "One line saying what needs doing" },
                    "description": { "type": "string", "description": "The detail behind the title" },
                    "status": { "type": "string", "enum": ["backlog", "todo", "in_progress", "done", "canceled"], "description": "Board column (default backlog)" },
                    "priority": { "type": "string", "enum": ["none", "urgent", "high", "medium", "low"], "description": "Default none" },
                    "assignee": { "type": "string", "description": "Who holds it" },
                    "labels": { "type": "array", "items": { "type": "string" }, "description": "Free-form tags" },
                    "kind": { "type": "string", "enum": ["issue", "pr", "epic"], "description": "What it is (default issue)" },
                    "source": { "type": "string", "enum": ["team", "git", "crm", "helpdesk", "cms", "agent"], "description": "Which surface opened it (default agent)" },
                    "repo": { "type": "string", "description": "Git repository this work belongs to" },
                    "session": { "type": "string", "description": "Agent-session id to link — stored as extRef `session:<id>`" },
                    "extRef": { "type": "string", "description": "Raw external anchor, when it is not a session (e.g. a PR branch)" }
                },
                "required": ["key", "title"]
            }
        })
    }
}

impl Default for TrackerCreateTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for TrackerCreateTool {
    fn name(&self) -> &str {
        "tracker_create"
    }
    fn description(&self) -> &str {
        "Open a work item on a board."
    }
    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }
    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let args: TrackerCreateArgs = serde_json::from_value(params)?;
        let key = match args.key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => k,
            None => return Ok(ToolResult::ok(envelope_err("tracker_create", "create", "INVALID_ARGS", "key required"))),
        };
        let title = match args.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) => t,
            None => return Ok(ToolResult::ok(envelope_err("tracker_create", "create", "INVALID_ARGS", "title required"))),
        };

        if let Some(err) = require_key(&self.api, "tracker_create", "create") {
            return err;
        }

        let mut body = Map::new();
        body.insert("title".into(), json!(title));
        if let Some(d) = args.description { body.insert("description".into(), json!(d)); }
        if let Some(s) = args.status { body.insert("status".into(), json!(s)); }
        if let Some(p) = args.priority { body.insert("priority".into(), json!(p)); }
        if let Some(a) = args.assignee { body.insert("assignee".into(), json!(a)); }
        if let Some(l) = args.labels { body.insert("labels".into(), json!(l)); }
        body.insert("kind".into(), json!(args.kind.unwrap_or_else(|| "issue".into())));
        body.insert("source".into(), json!(args.source.unwrap_or_else(|| "agent".into())));
        if let Some(r) = args.repo { body.insert("repo".into(), json!(r)); }
        if let Some(anc) = anchor(args.session.as_deref(), args.ext_ref.as_deref()) {
            body.insert("extRef".into(), json!(anc));
        }

        let path = issues_path(key);
        let res = self.api.call(reqwest::Method::POST, &path, Some(Value::Object(body)), &[]).await.map(|response| response.body);
        respond("tracker_create", "create", res)
    }
}

// ---------------------------------------------------------------------------
// tracker_update → PATCH /v1/tracker/projects/{key}/issues/{number}
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct TrackerUpdateArgs {
    key: Option<String>,
    number: Option<i64>,
    title: Option<String>,
    description: Option<String>,
    status: Option<String>,
    priority: Option<String>,
    assignee: Option<String>,
    labels: Option<Vec<String>>,
    session: Option<String>,
    #[serde(alias = "extRef")]
    ext_ref: Option<String>,
}

pub struct TrackerUpdateTool {
    api: HanzoApi,
}

impl TrackerUpdateTool {
    pub fn new() -> Self {
        Self { api: HanzoApi::from_env() }
    }
    pub fn schema() -> Value {
        json!({
            "name": "tracker_update",
            "description": "Update one work item by its board key and number (ENG-14 → key ENG, number 14). Only the fields you pass change. This is how an agent reports progress: move to in_progress when you start and done when you finish. Pass `session` to link (or relink) the item to the agent session doing the work.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Board key, e.g. ENG" },
                    "number": { "type": "number", "description": "Issue number within the board — the 14 of ENG-14" },
                    "title": { "type": "string", "description": "New title" },
                    "description": { "type": "string", "description": "New description" },
                    "status": { "type": "string", "enum": ["backlog", "todo", "in_progress", "done", "canceled"], "description": "Move to this column" },
                    "priority": { "type": "string", "enum": ["none", "urgent", "high", "medium", "low"] },
                    "assignee": { "type": "string", "description": "Hand it to someone" },
                    "labels": { "type": "array", "items": { "type": "string" } },
                    "session": { "type": "string", "description": "Agent-session id to link — stored as extRef `session:<id>`" },
                    "extRef": { "type": "string", "description": "Raw external anchor, when it is not a session" }
                },
                "required": ["key", "number"]
            }
        })
    }
}

impl Default for TrackerUpdateTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for TrackerUpdateTool {
    fn name(&self) -> &str {
        "tracker_update"
    }
    fn description(&self) -> &str {
        "Update one work item by its board key and number."
    }
    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }
    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let args: TrackerUpdateArgs = serde_json::from_value(params)?;
        let key = match args.key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => k,
            None => return Ok(ToolResult::ok(envelope_err("tracker_update", "update", "INVALID_ARGS", "key required"))),
        };
        let number = match args.number {
            Some(n) => n,
            None => return Ok(ToolResult::ok(envelope_err("tracker_update", "update", "INVALID_ARGS", "number required"))),
        };

        if let Some(err) = require_key(&self.api, "tracker_update", "update") {
            return err;
        }

        let mut body = Map::new();
        if let Some(t) = args.title { body.insert("title".into(), json!(t)); }
        if let Some(d) = args.description { body.insert("description".into(), json!(d)); }
        if let Some(s) = args.status { body.insert("status".into(), json!(s)); }
        if let Some(p) = args.priority { body.insert("priority".into(), json!(p)); }
        if let Some(a) = args.assignee { body.insert("assignee".into(), json!(a)); }
        if let Some(l) = args.labels { body.insert("labels".into(), json!(l)); }
        if let Some(anc) = anchor(args.session.as_deref(), args.ext_ref.as_deref()) {
            body.insert("extRef".into(), json!(anc));
        }

        if body.is_empty() {
            return Ok(ToolResult::ok(envelope_err(
                "tracker_update",
                "update",
                "INVALID_ARGS",
                "nothing to update — pass at least one field",
            )));
        }

        let path = format!("{}/{}", issues_path(key), number);
        let res = self.api.call(reqwest::Method::PATCH, &path, Some(Value::Object(body)), &[]).await.map(|response| response.body);
        respond("tracker_update", "update", res)
    }
}

// ---------------------------------------------------------------------------
// tracker — Unified Hanzo Cloud /v1/tracker work-item tool (HIP-0300)
// ---------------------------------------------------------------------------

pub struct TrackerTool {
    boards: TrackerBoardsTool,
    issues: TrackerIssuesTool,
    create: TrackerCreateTool,
    update: TrackerUpdateTool,
}

impl TrackerTool {
    pub fn new() -> Self {
        Self {
            boards: TrackerBoardsTool::new(),
            issues: TrackerIssuesTool::new(),
            create: TrackerCreateTool::new(),
            update: TrackerUpdateTool::new(),
        }
    }

    pub fn schema() -> Value {
        json!({
            "name": "tracker",
            "description": "Workspace boards in Hanzo Team. Call workspaces, then supply its exact workspace slug. Team create and update require an active private board, key and extRef or session. Update also requires the matching number. Use title, description, priority, status. Without a workspace the legacy org tracker is used.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["workspaces", "boards", "issues", "create", "update"]
                    },
                    "workspace": { "type": "string", "description": "Exact Hanzo Team workspace URL slug returned by workspaces" },
                    "key": { "type": "string", "description": "Board key, e.g. ENG (required for issues, create, update)" },
                    "number": { "type": "number", "description": "Issue number within the board, e.g. 14 for ENG-14 (required for update)" },
                    "title": { "type": "string", "description": "Work item title (required for create)" },
                    "description": { "type": "string", "description": "Work item description" },
                    "status": { "type": "string", "enum": ["backlog", "todo", "in_progress", "done", "canceled"] },
                    "priority": { "type": "string", "enum": ["none", "urgent", "high", "medium", "low"] },
                    "assignee": { "type": "string" },
                    "labels": { "type": "array", "items": { "type": "string" } },
                    "kind": { "type": "string", "enum": ["issue", "pr", "epic"] },
                    "source": { "type": "string", "enum": ["team", "git", "crm", "helpdesk", "cms", "agent"] },
                    "repo": { "type": "string", "description": "Git repository slug" },
                    "session": { "type": "string", "description": "Agent session ID to link via extRef session:<id>" },
                    "extRef": { "type": "string", "description": "External anchor when not a session" }
                },
                "required": ["action"]
            }
        })
    }
}

impl Default for TrackerTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for TrackerTool {
    fn name(&self) -> &str {
        "tracker"
    }

    fn description(&self) -> &str {
        "Hanzo Team workspace and Hanzo Cloud work-item tracker"
    }

    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }

    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let action = params.get("action").and_then(Value::as_str).unwrap_or("").to_string();
        if action == "workspaces" || params.get("workspace").is_some() {
            let api = &self.boards.api;
            if let Some(err) = require_key(api, "tracker", "team") {
                return err;
            }
            let reply = team::run(api, &action, &params).await;
            return Ok(ToolResult::ok(match reply {
                Ok(value) => envelope_ok("tracker", &action, value),
                Err(e) => envelope_err("tracker", &action, "TEAM", e.to_string()),
            }));
        }
        let mut out = match action.as_str() {
            "boards" => self.boards.execute(params).await?,
            "issues" => self.issues.execute(params).await?,
            "create" => self.create.execute(params).await?,
            "update" => self.update.execute(params).await?,
            _ => {
                return Ok(ToolResult::ok(envelope_err(
                    "tracker",
                    &action,
                    "INVALID_ARGS",
                    "action must be one of: workspaces, boards, issues, create, update",
                )))
            }
        };
        if out.content.get("meta").is_some() {
            out.content["meta"]["tool"] = json!("tracker");
            out.content["meta"]["action"] = json!(action);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tracker_schemas() {
        let boards = TrackerBoardsTool::schema();
        assert_eq!(boards["name"], "tracker_boards");

        let issues = TrackerIssuesTool::schema();
        assert_eq!(issues["name"], "tracker_issues");
        assert!(issues["inputSchema"]["required"].as_array().unwrap().contains(&json!("key")));

        let create = TrackerCreateTool::schema();
        assert_eq!(create["name"], "tracker_create");
        assert!(create["inputSchema"]["required"].as_array().unwrap().contains(&json!("title")));

        let update = TrackerUpdateTool::schema();
        assert_eq!(update["name"], "tracker_update");
        assert!(update["inputSchema"]["required"].as_array().unwrap().contains(&json!("number")));
    }

    #[test]
    fn test_anchor_formatting() {
        assert_eq!(anchor(Some("sess-123"), None), Some("session:sess-123".to_string()));
        assert_eq!(anchor(Some("sess-123"), Some("pr-456")), Some("session:sess-123".to_string()));
        assert_eq!(anchor(None, Some("pr-456")), Some("pr-456".to_string()));
        assert_eq!(anchor(None, None), None);
    }

    #[test]
    fn issues_path_targets_v1_task_preserving_key() {
        assert_eq!(issues_path("ENG"), "/v1/task/projects/ENG/issues");
        assert_eq!(issues_path("  mcp "), "/v1/task/projects/mcp/issues");
    }

    #[tokio::test]
    async fn tracker_boards_targets_v1_task_and_falls_back_on_factory_unavailable() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let line = req.lines().next().unwrap_or("").to_string();
                seen.push(line.clone());
                let (status, body) = if line.starts_with("GET /v1/task/projects ") {
                    ("503 Service Unavailable", r#"{"detail":"Factory unavailable","status":503}"#)
                } else if line.starts_with("GET /v1/task/issues?") {
                    ("200 OK", r#"{"issues":[{"project":"ENG","number":1,"title":"Work"}],"count":1}"#)
                } else if line.starts_with("GET /v1/git/repos?") {
                    ("200 OK", r#"{"data":[{"id":"r1","org":"hanzo","name":"mcp"}]}"#)
                } else {
                    ("404 Not Found", r#"{"error":"not found"}"#)
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });

        let tool = TrackerBoardsTool {
            api: HanzoApi::with(base, Some("sk-test".into()), None, None),
        };
        let res = tool.execute(json!({})).await.unwrap();
        assert_eq!(res.content["ok"], true, "{}", res.content);
        let keys: Vec<&str> = res.content["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| b["key"].as_str())
            .collect();
        assert_eq!(keys, vec!["ENG", "mcp"]);
        let seen = srv.await.unwrap();
        assert!(seen.iter().any(|l| l.starts_with("GET /v1/task/projects ")));
    }
}
