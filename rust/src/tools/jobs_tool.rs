//! `jobs`: the work the people and agents of one organization share, on Hanzo Cloud.
//!
//! `schema/jobs.json` defines the tool, its limits and the operations it calls; the TypeScript
//! and Python servers do the same. Who holds what is the server's to decide: nothing is kept or
//! queued here.

use super::msg_tool::{cloud, seat, Refusal};
use crate::{MCPTool, ToolResult};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

const SCHEMA: &str = include_str!("../../schema/jobs.json");

fn schema() -> &'static Value {
    static DEFINITION: OnceLock<Value> = OnceLock::new();
    DEFINITION.get_or_init(|| serde_json::from_str(SCHEMA).expect("schema/jobs.json is JSON"))
}

fn limit(name: &str) -> usize {
    schema()["limits"][name].as_u64().unwrap_or(0) as usize
}

/// One request, parsed from the arguments. A call that is none of these cannot be made.
#[derive(Debug, PartialEq)]
pub enum Request {
    List,
    Add(Value),
    Take(String),
    /// The id, then which end (`result`, `failed` or `back`) and its text.
    Done(String, &'static str, String),
}

fn refused<T>(why: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::Args(why.into()))
}

fn text(args: &Map<String, Value>, key: &str, max: usize) -> Result<Option<String>, Refusal> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() && s.len() <= max => Ok(Some(s.clone())),
        _ => refused(format!("{key} must be 1 to {max} bytes.")),
    }
}

/// An id is one plain path segment.
fn is_id(s: &str) -> bool {
    s.len() <= 64
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

pub fn parse(args: &Value) -> Result<Request, Refusal> {
    let Some(args) = args.as_object() else { return refused("jobs takes an object.") };
    let given = |key: &str| args.get(key).is_some_and(|v| !v.is_null());
    let ends: Vec<&'static str> = ["result", "failed", "back"].into_iter().filter(|k| given(k)).collect();
    let take = args.get("take").and_then(Value::as_bool) == Some(true);
    let adds = ["title", "goal", "touches", "to"].iter().any(|k| given(k));
    if given("id") {
        let id = text(args, "id", 64)?.unwrap_or_default();
        if !is_id(&id) {
            return refused("that is not a job id.");
        }
        return match (take, ends.as_slice(), adds) {
            (true, [], false) => Ok(Request::Take(id)),
            (false, [end], false) => {
                let why = text(args, end, limit("text"))?.unwrap_or_default();
                Ok(Request::Done(id, end, why))
            }
            _ => refused("with an id give exactly one of take, result, failed or back."),
        };
    }
    if take || !ends.is_empty() {
        return refused("take, result, failed and back need an id.");
    }
    if !adds {
        return Ok(Request::List);
    }
    let Some(title) = text(args, "title", limit("title"))? else { return refused("a new job needs a title.") };
    let mut job = json!({ "title": title });
    for (key, max) in [("goal", limit("text")), ("to", 128)] {
        if let Some(v) = text(args, key, max)? {
            job[key] = json!(v);
        }
    }
    if given("touches") {
        let fits = |t: &Value| t.as_str().is_some_and(|t| !t.is_empty() && t.len() <= limit("touch"));
        match args["touches"].as_array() {
            Some(all) if all.len() <= limit("touches") && all.iter().all(fits) => job["touches"] = json!(all),
            _ => return refused(format!("touches is at most {} short names.", limit("touches"))),
        }
    }
    Ok(Request::Add(job))
}

async fn act(args: &Value) -> Result<Value, Refusal> {
    let post = reqwest::Method::POST;
    match parse(args)? {
        Request::List => cloud(reqwest::Method::GET, "/v1/jobs", None).await,
        Request::Add(job) => cloud(post, "/v1/jobs", Some(job)).await,
        Request::Take(id) => {
            cloud(post, &format!("/v1/jobs/{id}/take"), Some(json!({ "session": seat().id() }))).await
        }
        Request::Done(id, end, why) => {
            let mut body = json!({ "session": seat().id() });
            body[end] = json!(why);
            cloud(post, &format!("/v1/jobs/{id}/done"), Some(body)).await
        }
    }
}

#[derive(Default)]
pub struct JobsTool;

impl JobsTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl MCPTool for JobsTool {
    fn name(&self) -> &str {
        "jobs"
    }

    fn description(&self) -> &str {
        schema()["description"].as_str().unwrap_or("")
    }

    fn parameters(&self) -> Value {
        schema()["inputSchema"].clone()
    }

    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let meta = json!({ "tool": "jobs" });
        Ok(ToolResult::ok(match act(&params).await {
            Ok(data) => json!({ "ok": true, "data": data, "error": null, "meta": meta }),
            Err(e) => json!({
                "ok": false, "data": null,
                "error": { "code": e.code(), "message": e.message() }, "meta": meta
            }),
        }))
    }
}
