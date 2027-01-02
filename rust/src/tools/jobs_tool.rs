//! Org-wide durable background jobs tool (`jobs`, HIP-0300).
//!
//! Dispatches and manages durable jobs across all workers and machines in the
//! caller's organization over `/v1/jobs` and `/v1/machines`:
//!
//!   submit    POST /v1/jobs               submit a job to a machine or role
//!   status    GET  /v1/jobs/{id}          inspect job status and result
//!   list      GET  /v1/jobs               list jobs with optional filters
//!   logs      GET  /v1/jobs/{id}/logs     fetch job output logs
//!   wait      POST /v1/jobs/{id}/wait     wait for job completion
//!   cancel    POST /v1/jobs/{id}/cancel   cancel a queued or running job
//!   machines  GET  /v1/machines           list online org worker machines

use anyhow::Result;
use async_trait::async_trait;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{envelope_err, envelope_ok, refused};
use crate::hanzo_api::{HanzoApi, NO_KEY};
use crate::{MCPTool, ToolResult};

const TOOL: &str = "jobs";

pub const JOBS_ACTIONS: &[&str] = &[
    "submit", "status", "list", "logs", "wait", "cancel", "machines",
];

const DESCRIPTION: &str = "Org-wide durable background jobs across all workers and machines in your organization (/v1/jobs and /v1/machines). \
submit {command|task, machine?, role?, repo?, branch?, env?, namespace?, idempotency_key?, timeout_s?, wait?} queues a job; \
status {id} reads job state; \
list {status?, machine?, role?, limit?} lists org jobs; \
logs {id, tail?, since?} fetches job logs; \
wait {id, timeout_s?} blocks until completion; \
cancel {id, reason?} cancels a job; \
machines lists registered org worker machines.";

#[derive(Debug, PartialEq)]
struct Request {
    method: Method,
    path: String,
    query: Vec<(&'static str, String)>,
    headers: Vec<(&'static str, String)>,
    body: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
struct JobsArgs {
    action: Option<String>,
    #[serde(alias = "job_id", alias = "jobId")]
    id: Option<String>,
    command: Option<String>,
    task: Option<String>,
    machine: Option<String>,
    role: Option<String>,
    repo: Option<String>,
    branch: Option<String>,
    env: Option<Value>,
    namespace: Option<String>,
    #[serde(alias = "idempotencyKey")]
    idempotency_key: Option<String>,
    #[serde(alias = "timeoutSeconds", alias = "timeout_seconds")]
    timeout_s: Option<Value>,
    wait: Option<bool>,
    status: Option<String>,
    limit: Option<Value>,
    tail: Option<Value>,
    since: Option<String>,
    reason: Option<String>,
}

fn said(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn job_id_of(args: &JobsArgs) -> std::result::Result<&str, String> {
    let s = said(&args.id).ok_or("id required")?;
    let clean = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        && !s.chars().all(|c| c == '.');
    if clean {
        Ok(s)
    } else {
        Err(format!("id {s:?} is not a valid job identifier"))
    }
}

fn positive_int(field: &str, raw: Option<&Value>) -> std::result::Result<Option<i64>, String> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_i64() {
            Some(n) if n > 0 => Ok(Some(n)),
            _ => Err(format!("{field} must be a positive integer (> 0)")),
        },
    }
}

fn plan(args: &JobsArgs) -> std::result::Result<(String, Request), String> {
    let action = args.action.as_deref().unwrap_or("").trim().to_lowercase();
    let request = match action.as_str() {
        "submit" => {
            let command = said(&args.command);
            let task = said(&args.task);
            if command.is_none() && task.is_none() {
                return Err("command or task required".into());
            }
            let mut body = Map::new();
            for (key, value) in [
                ("command", command),
                ("task", task),
                ("machine", said(&args.machine)),
                ("role", said(&args.role)),
                ("repo", said(&args.repo)),
                ("branch", said(&args.branch)),
                ("namespace", said(&args.namespace)),
            ] {
                if let Some(v) = value {
                    body.insert(key.into(), json!(v));
                }
            }
            if let Some(env) = &args.env {
                if !env.is_null() {
                    if !env.is_object() {
                        return Err("env must be a JSON object".into());
                    }
                    body.insert("env".into(), env.clone());
                }
            }
            let mut headers = Vec::new();
            if let Some(idem) = said(&args.idempotency_key) {
                body.insert("idempotency_key".into(), json!(idem));
                headers.push(("Idempotency-Key", idem.to_string()));
            }
            if let Some(timeout_s) = positive_int("timeout_s", args.timeout_s.as_ref())? {
                body.insert("timeout_s".into(), json!(timeout_s));
            }
            if let Some(wait) = args.wait {
                body.insert("wait".into(), json!(wait));
            }
            Request {
                method: Method::POST,
                path: "/v1/jobs".into(),
                query: vec![],
                headers,
                body: Some(Value::Object(body)),
            }
        }
        "status" => Request {
            method: Method::GET,
            path: format!("/v1/jobs/{}", job_id_of(args)?),
            query: vec![],
            headers: vec![],
            body: None,
        },
        "list" => {
            let mut query = Vec::new();
            for (key, value) in [
                ("status", said(&args.status)),
                ("machine", said(&args.machine)),
                ("role", said(&args.role)),
            ] {
                if let Some(v) = value {
                    query.push((key, v.to_string()));
                }
            }
            if let Some(limit) = positive_int("limit", args.limit.as_ref())? {
                query.push(("limit", limit.to_string()));
            }
            Request {
                method: Method::GET,
                path: "/v1/jobs".into(),
                query,
                headers: vec![],
                body: None,
            }
        }
        "logs" => {
            let id = job_id_of(args)?;
            let mut query = Vec::new();
            if let Some(tail) = positive_int("tail", args.tail.as_ref())? {
                query.push(("tail", tail.to_string()));
            }
            if let Some(since) = said(&args.since) {
                query.push(("since", since.to_string()));
            }
            Request {
                method: Method::GET,
                path: format!("/v1/jobs/{id}/logs"),
                query,
                headers: vec![],
                body: None,
            }
        }
        "wait" => {
            let id = job_id_of(args)?;
            let mut body = Map::new();
            if let Some(timeout_s) = positive_int("timeout_s", args.timeout_s.as_ref())? {
                body.insert("timeout_s".into(), json!(timeout_s));
            }
            Request {
                method: Method::POST,
                path: format!("/v1/jobs/{id}/wait"),
                query: vec![],
                headers: vec![],
                body: Some(Value::Object(body)),
            }
        }
        "cancel" => {
            let id = job_id_of(args)?;
            let mut body = Map::new();
            if let Some(reason) = said(&args.reason) {
                body.insert("reason".into(), json!(reason));
            }
            Request {
                method: Method::POST,
                path: format!("/v1/jobs/{id}/cancel"),
                query: vec![],
                headers: vec![],
                body: Some(Value::Object(body)),
            }
        }
        "machines" => Request {
            method: Method::GET,
            path: "/v1/machines".into(),
            query: vec![],
            headers: vec![],
            body: None,
        },
        "" => {
            return Err(format!(
                "action required: one of {}",
                JOBS_ACTIONS.join(", ")
            ))
        }
        other => {
            return Err(format!(
                "unknown action {other:?}: one of {}",
                JOBS_ACTIONS.join(", ")
            ))
        }
    };
    Ok((action, request))
}

fn encode_query_value(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn format_path(req: &Request) -> String {
    if req.query.is_empty() {
        return req.path.clone();
    }
    let query: Vec<String> = req
        .query
        .iter()
        .map(|(k, v)| format!("{k}={}", encode_query_value(v)))
        .collect();
    format!("{}?{}", req.path, query.join("&"))
}

pub struct JobsTool {
    api: HanzoApi,
}

impl JobsTool {
    pub fn new() -> Self {
        Self {
            api: HanzoApi::from_env(),
        }
    }

    pub fn schema() -> Value {
        json!({
            "name": TOOL,
            "description": DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": JOBS_ACTIONS,
                        "description": "Job action: submit | status | list | logs | wait | cancel | machines"
                    },
                    "id": {
                        "type": "string",
                        "description": "Job identifier (status, logs, wait, cancel; aliases: job_id, jobId)"
                    },
                    "command": {
                        "type": "string",
                        "description": "Shell or binary command to execute (submit)"
                    },
                    "task": {
                        "type": "string",
                        "description": "High-level task specification for a worker (submit)"
                    },
                    "machine": {
                        "type": "string",
                        "description": "Target worker machine name (submit, list)"
                    },
                    "role": {
                        "type": "string",
                        "description": "Target worker role (submit, list)"
                    },
                    "repo": {
                        "type": "string",
                        "description": "Repository slug or URL for the job (submit)"
                    },
                    "branch": {
                        "type": "string",
                        "description": "Git branch for the job (submit)"
                    },
                    "env": {
                        "type": "object",
                        "description": "Environment variables map passed to the job (submit)"
                    },
                    "namespace": {
                        "type": "string",
                        "description": "Job queue namespace (submit)"
                    },
                    "idempotency_key": {
                        "type": "string",
                        "description": "Idempotency key for deduplicated job submission (submit)"
                    },
                    "timeout_s": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Timeout in seconds (submit, wait)"
                    },
                    "wait": {
                        "type": "boolean",
                        "description": "Block submit until the job finishes (submit)"
                    },
                    "status": {
                        "type": "string",
                        "description": "Filter listed jobs by status (list)"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum jobs to return (list)"
                    },
                    "tail": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Number of trailing log lines to return (logs)"
                    },
                    "since": {
                        "type": "string",
                        "description": "Timestamp or log cursor to read logs after (logs)"
                    },
                    "reason": {
                        "type": "string",
                        "description": "Optional cancellation reason (cancel)"
                    }
                },
                "required": ["action"]
            }
        })
    }
}

impl Default for JobsTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for JobsTool {
    fn name(&self) -> &str {
        TOOL
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }

    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let action_hint = params
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let args: JobsArgs = match serde_json::from_value(params) {
            Ok(a) => a,
            Err(e) => {
                return Ok(ToolResult::ok(envelope_err(
                    TOOL,
                    &action_hint,
                    "INVALID_ARGS",
                    format!("invalid arguments: {e}"),
                )));
            }
        };
        let (action, request) = match plan(&args) {
            Ok(planned) => planned,
            Err(message) => {
                return Ok(ToolResult::ok(envelope_err(
                    TOOL,
                    &action_hint,
                    "INVALID_ARGS",
                    message,
                )));
            }
        };

        if let Err(msg) = self.api.require_key() {
            let code = if msg == NO_KEY {
                "SIGNED_OUT"
            } else {
                "NO_API_KEY"
            };
            return Ok(ToolResult::ok(envelope_err(TOOL, &action, code, msg)));
        }

        let path = format_path(&request);
        Ok(
            match self
                .api
                .call(request.method, &path, request.body, &request.headers)
                .await
            {
                Ok(answer) => ToolResult::ok(envelope_ok(TOOL, &action, answer.body)),
                Err(e) => refused(TOOL, &action, &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err(TOOL, &action, "UPSTREAM", e.to_string()))
                }),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planned(v: Value) -> std::result::Result<Request, String> {
        let args: JobsArgs = serde_json::from_value(v).map_err(|e| e.to_string())?;
        plan(&args).map(|(_, req)| req)
    }

    #[test]
    fn every_schema_action_plans_cleanly() {
        let schema = JobsTool::schema();
        let named: Vec<&str> = schema["inputSchema"]["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        assert_eq!(named, JOBS_ACTIONS);
        for action in JOBS_ACTIONS {
            let got = planned(json!({
                "action": action,
                "id": "job-1",
                "command": "echo ok"
            }));
            assert!(got.is_ok(), "{action}: {got:?}");
        }
    }

    #[test]
    fn submit_forwards_all_fields_and_idempotency_header() {
        let req = planned(json!({
            "action": "submit",
            "command": "make test",
            "task": "verify suite",
            "machine": "worker-1",
            "role": "ci",
            "repo": "hanzoai/mcp",
            "branch": "main",
            "env": { "CI": "1" },
            "namespace": "builds",
            "idempotency_key": "idem-job-1",
            "timeout_s": 600,
            "wait": true
        }))
        .unwrap();
        assert_eq!((req.method, req.path.as_str()), (Method::POST, "/v1/jobs"));
        assert_eq!(
            req.headers,
            vec![("Idempotency-Key", "idem-job-1".to_string())]
        );
        assert_eq!(
            req.body.unwrap(),
            json!({
                "command": "make test",
                "task": "verify suite",
                "machine": "worker-1",
                "role": "ci",
                "repo": "hanzoai/mcp",
                "branch": "main",
                "namespace": "builds",
                "env": { "CI": "1" },
                "idempotency_key": "idem-job-1",
                "timeout_s": 600,
                "wait": true
            })
        );
    }

    #[test]
    fn status_list_logs_wait_cancel_and_machines_route_cleanly() {
        let st = planned(json!({ "action": "status", "id": "job_9" })).unwrap();
        assert_eq!(
            (st.method, st.path.as_str()),
            (Method::GET, "/v1/jobs/job_9")
        );

        let list = planned(json!({
            "action": "list",
            "status": "running",
            "machine": "worker-2",
            "role": "builder",
            "limit": 50
        }))
        .unwrap();
        assert_eq!(
            format_path(&list),
            "/v1/jobs?status=running&machine=worker-2&role=builder&limit=50"
        );

        let logs = planned(json!({
            "action": "logs",
            "id": "job_9",
            "tail": 200,
            "since": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(
            format_path(&logs),
            "/v1/jobs/job_9/logs?tail=200&since=2026-01-01T00%3A00%3A00Z"
        );

        let wait = planned(json!({ "action": "wait", "id": "job_9", "timeout_s": 120 })).unwrap();
        assert_eq!(
            (wait.method, wait.path.as_str()),
            (Method::POST, "/v1/jobs/job_9/wait")
        );
        assert_eq!(wait.body.unwrap(), json!({ "timeout_s": 120 }));

        let cancel = planned(json!({
            "action": "cancel",
            "id": "job_9",
            "reason": "superseded"
        }))
        .unwrap();
        assert_eq!(
            (cancel.method, cancel.path.as_str()),
            (Method::POST, "/v1/jobs/job_9/cancel")
        );
        assert_eq!(cancel.body.unwrap(), json!({ "reason": "superseded" }));

        let machines = planned(json!({ "action": "machines" })).unwrap();
        assert_eq!(
            (machines.method, machines.path.as_str()),
            (Method::GET, "/v1/machines")
        );
    }

    #[test]
    fn rejects_invalid_ids_and_arguments() {
        for bad in ["../x", "a/b", "..", ".", "a b", "a?b", "a#b"] {
            assert!(planned(json!({ "action": "status", "id": bad })).is_err());
            assert!(planned(json!({ "action": "logs", "id": bad })).is_err());
            assert!(planned(json!({ "action": "wait", "id": bad })).is_err());
            assert!(planned(json!({ "action": "cancel", "id": bad })).is_err());
        }
        assert!(planned(json!({ "action": "submit" })).is_err());
        assert!(planned(json!({ "action": "submit", "command": "x", "timeout_s": 0 })).is_err());
        assert!(planned(json!({ "action": "submit", "command": "x", "env": ["bad"] })).is_err());
        assert!(planned(json!({ "action": "list", "limit": -1 })).is_err());
        assert!(planned(json!({ "action": "logs", "id": "j1", "tail": 0 })).is_err());
        assert!(planned(json!({ "action": "wait", "id": "j1", "timeout_s": -5 })).is_err());
        assert!(planned(json!({ "action": "nope" })).is_err());
    }
}
