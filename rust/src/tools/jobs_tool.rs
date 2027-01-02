//! `jobs`: the work the agents of one organization share, on Hanzo Cloud's task queue.
//!
//! `schema/jobs.json` defines the tool and its limits; the TypeScript and Python servers do the
//! same. A job is one task on a queue of its own name, so a claim is for that job and the queue
//! gives it to one. The lease is renewed while the session works. Nothing is kept here.

use super::msg_tool::{cloud, envelope, is_person, line, random, seat, sign_in, who, Peer, Refusal};
use crate::{MCPTool, ToolResult};
use anyhow::Result;
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const SCHEMA: &str = include_str!("../../schema/jobs.json");

fn schema() -> &'static Value {
    static DEFINITION: OnceLock<Value> = OnceLock::new();
    DEFINITION.get_or_init(|| serde_json::from_str(SCHEMA).expect("schema/jobs.json is JSON"))
}

fn limit(name: &str) -> usize {
    schema()["limits"][name].as_u64().unwrap_or(0) as usize
}

fn queue() -> &'static str {
    schema()["queue"].as_str().unwrap_or("")
}

/// One request, parsed from the arguments. A call that is none of these cannot be made.
#[derive(Debug, PartialEq)]
pub enum Request {
    List,
    Add(Value),
    Take(String),
    /// The id, then which end (`result`, `failed` or `back`) and its text.
    End(String, &'static str, String),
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
    let adds = ["title", "goal", "touches"].iter().any(|k| given(k));
    if given("id") {
        let id = text(args, "id", 64)?.unwrap_or_default();
        if !is_id(&id) {
            return refused("that is not a job id.");
        }
        return match (take, ends.as_slice(), adds) {
            (true, [], false) => Ok(Request::Take(id)),
            (false, [end], false) => {
                let why = text(args, end, limit("text"))?.unwrap_or_default();
                Ok(Request::End(id, end, why))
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
    if let Some(goal) = text(args, "goal", limit("text"))? {
        job["goal"] = json!(goal);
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

/// A job as the board shows it: `state` is open, taken, done, failed or canceled; `from` added
/// it, `by` has it or ended it, `note` is what came of it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Job {
    pub id: String,
    pub state: &'static str,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub touches: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|t| t.with_timezone(&Utc))
}

/// The job a task is. Its holder is the session whose card has it, else the person whose login
/// took it. A lease that ran out holds nothing. Pure.
pub fn view(task: &Value, peers: &[Peer], now: DateTime<Utc>) -> Job {
    let string = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let (input, result) = (&task["input"], &task["result"]);
    let id = string(&task["execution"]["workflowId"]).unwrap_or_default();
    let status = task["status"].as_str().unwrap_or("").trim_start_matches("ACTIVITY_TASK_STATE_");
    let state = match status {
        "COMPLETED" => "done",
        "FAILED" => "failed",
        "CANCELED" => "canceled",
        "STARTED" if time(&task["leaseExpiry"]).is_some_and(|t| t > now) => "taken",
        _ => "open",
    };
    let by = if state == "taken" {
        let holder = peers.iter().find(|p| p.jobs.contains(&id)).map(|p| p.id.clone());
        holder.or_else(|| string(&task["identity"]))
    } else {
        string(&result["by"])
    };
    Job {
        state,
        title: string(&input["title"]).unwrap_or_default(),
        goal: string(&input["goal"]),
        touches: input["touches"].as_array().into_iter().flatten().filter_map(string).collect(),
        from: string(&input["from"]),
        by,
        at: string(&task["startTime"]),
        note: string(&result["text"]).or_else(|| string(&task["failureCause"])).or_else(|| string(&task["lastBusyReason"])),
        id,
    }
}

/// The taken job that touches something `job` touches, if any. Pure.
pub fn clash<'a>(job: &Job, jobs: &'a [Job]) -> Option<&'a Job> {
    jobs.iter().find(|j| j.id != job.id && j.state == "taken" && j.touches.iter().any(|t| job.touches.contains(t)))
}

struct Board {
    tasks: BTreeMap<String, Value>,
    jobs: Vec<Job>,
    peers: Vec<Peer>,
}

impl Board {
    fn find(&self, id: &str) -> Result<&Job, Refusal> {
        self.jobs.iter().find(|j| j.id == id).ok_or_else(|| Refusal::Missing(format!("there is no job {id}.")))
    }
}

async fn tasks() -> Result<BTreeMap<String, Value>, Refusal> {
    let mut all = BTreeMap::new();
    let mut cursor = String::new();
    loop {
        let path = format!("{}?pageSize=1000&cursor={}", queue(), cursor.replace('|', "%7C"));
        let page = cloud(Method::GET, &path, None, false).await?;
        for task in page["activities"].as_array().into_iter().flatten().filter(|t| t["type"]["name"] == "job") {
            if let Some(id) = task["execution"]["workflowId"].as_str() {
                all.insert(id.to_string(), task.clone());
            }
        }
        match page["nextCursor"].as_str() {
            Some(next) if !next.is_empty() => cursor = next.to_string(),
            _ => return Ok(all),
        }
    }
}

/// Every job, as the queue and the directory have them now.
async fn board() -> Result<Board, Refusal> {
    let (peers, tasks) = tokio::try_join!(who(), tasks())?;
    let now = Utc::now();
    Ok(Board { jobs: tasks.values().map(|t| view(t, &peers, now)).collect(), tasks, peers })
}

fn lease(task: &Value) -> Value {
    json!({ "identity": task["identity"], "leaseEpoch": task["leaseEpoch"], "leaseToken": task["leaseToken"] })
}

/// One step of a job under its lease, with what it says.
async fn step(id: &str, verb: &str, lease: &Value, key: &str, said: Value) -> Result<Value, Refusal> {
    let mut body = lease.clone();
    body[key] = said;
    cloud(Method::POST, &format!("{}/{id}/{id}/{verb}", queue()), Some(body), true).await
}

async fn list() -> Result<Value, Refusal> {
    let Board { tasks, mut jobs, .. } = board().await?;
    let now = Utc::now();
    jobs.retain(|j| {
        let ended = time(&tasks[&j.id]["closeTime"]);
        matches!(j.state, "open" | "taken")
            || ended.is_some_and(|t| (now - t).num_milliseconds() < limit("ended") as i64)
    });
    let order = |j: &Job| ["taken", "open", "failed", "done", "canceled"].iter().position(|s| *s == j.state);
    jobs.sort_by(|a, b| (order(a), &a.at).cmp(&(order(b), &b.at)));
    Ok(json!({ "jobs": jobs }))
}

async fn add(mut job: Value) -> Result<Value, Refusal> {
    let me = seat().join().await?;
    job["from"] = json!(me);
    let id = format!("job-{}", random(4));
    let task = json!({
        "activityId": id, "runId": id, "requestId": id, "activityType": { "name": "job" }, "taskQueue": id,
        "heartbeatTimeout": format!("{}s", limit("lease")), "input": job
    });
    let task = cloud(Method::POST, queue(), Some(task), false).await?;
    Ok(json!(view(&task, &[], Utc::now())))
}

async fn take(id: String) -> Result<Value, Refusal> {
    let me = seat().join().await?;
    let before = board().await?;
    let job = before.find(&id)?;
    let holder = |j: &Job| j.by.clone().unwrap_or_else(|| "someone".into());
    match job.state {
        "open" => {}
        "taken" => return Err(Refusal::Conflict(format!("{} has it.", holder(job)))),
        state => return Err(Refusal::Conflict(format!("it is {state}."))),
    }
    let busy = |other: &Job| {
        let same: Vec<&str> = other.touches.iter().filter(|t| job.touches.contains(t)).map(String::as_str).collect();
        Refusal::Conflict(format!("{} has {} ({}), which touches {}.", holder(other), other.id, other.title, same.join(", ")))
    };
    if let Some(other) = clash(job, &before.jobs) {
        return Err(busy(other));
    }
    let claim = json!({ "taskQueue": id, "identity": me, "leaseSeconds": limit("lease") });
    let task = cloud(Method::POST, &format!("{}/claim", queue()), Some(claim), true).await?;
    if task.is_null() {
        return Err(Refusal::Conflict("someone took it just now.".into()));
    }
    let lease = lease(&task);
    let kept = async {
        seat().has(&id, Some(lease.clone())).await?;
        // Two that touch the same thing may be taken at one moment. Each then sees the other
        // here, and gives its own back: never both, at worst neither.
        clash(job, &board().await?.jobs).map_or(Ok(()), |other| Err(busy(other)))
    }
    .await;
    if let Err(why) = kept {
        let _ = step(&id, "release", &lease, "reason", json!(why.message())).await;
        let _ = seat().has(&id, None).await;
        return Err(why);
    }
    Ok(json!(Job { by: Some(me.to_string()), ..view(&task, &[], Utc::now()) }))
}

async fn end(id: &str, how: &str, said: String) -> Result<Value, Refusal> {
    let me = seat().join().await?;
    let now = board().await?;
    let job = now.find(id)?;
    if job.state != "taken" {
        return Err(Refusal::Conflict(format!("nobody has it; it is {}.", job.state)));
    }
    // Another's job while they are here. A person has no card, and keeps it all the same.
    if let Some(other) = job.by.as_deref().filter(|by| *by != me) {
        if is_person(other) || now.peers.iter().any(|p| p.id == other) {
            return Err(Refusal::Conflict(format!("{other} has it.")));
        }
    }
    let lease = lease(&now.tasks[id]);
    let task = match how {
        "result" => step(id, "complete", &lease, "result", json!({ "text": said, "by": me })).await?,
        "failed" => step(id, "fail", &lease, "cause", json!(said)).await?,
        _ => step(id, "release", &lease, "reason", json!(said)).await?,
    };
    let _ = seat().has(id, None).await;
    Ok(json!(view(&task, &[], Utc::now())))
}

async fn act(args: &Value) -> Result<Value, Refusal> {
    match parse(args)? {
        Request::List => list().await,
        Request::Add(job) => add(job).await,
        // On its own, so that a cancelled call does not stop between the claim and the card.
        Request::Take(id) => tokio::spawn(take(id)).await.unwrap_or_else(|e| Err(Refusal::Refused(e.to_string()))),
        Request::End(id, how, said) => end(&id, how, said).await,
    }
}

/// A job on one line: id, state, holder, who added it, title, what it touches, goal, note.
fn row(job: &Value) -> String {
    let text = |key: &str| job[key].as_str().unwrap_or("");
    let touches: Vec<&str> = job["touches"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let touches = touches.join(",");
    line(&[text("id"), text("state"), text("by"), text("from"), text("title"), &touches, text("goal"), text("note")])
}

/// `hanzo-mcp jobs`: the tool's own request, as the signed-in person.
pub async fn shell(args: Value) -> Result<String, Refusal> {
    sign_in().await?;
    let answer = act(&args).await?;
    let jobs = match answer["jobs"].as_array() {
        Some(all) => all.as_slice(),
        None => std::slice::from_ref(&answer),
    };
    Ok(jobs.iter().map(row).collect())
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
        Ok(ToolResult::ok(envelope("jobs", act(&params).await)))
    }
}
