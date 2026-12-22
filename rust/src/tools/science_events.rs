//! An SSE wake is a hint. Only a matching standalone activity read proves a
//! terminal state. Neither the feed nor the activity is safe to echo to an agent.
use super::{
    envelope_err, envelope_ok, HanzoApi, ToolResult, DEFAULT_RUNS_NAMESPACE, FLOW_ACTIVITIES_PATH,
    FLOW_EVENTS_PATH, RESEARCH, WORKER_ACTIVITIES_READ,
};
use reqwest::{header, Client, RequestBuilder, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

const ACTION: &str = "events";
const MAX_BODY: usize = 1 << 20;
type Error = (&'static str, &'static str);
const INVALID: Error = (
    "INVALID_ARGS",
    "events needs an activity id, optional run_id, namespace runs or gpu-jobs and wait_ms 1..43200000",
);
const PROTOCOL: Error = (
    "INVALID_STREAM",
    "Malformed or oversized SSE frame. Job state unknown.",
);
const SNAPSHOT: Error = (
    "INVALID_ACTIVITY",
    "No matching activity state. Job state unknown.",
);
const GAP: Error = (
    "STREAM_GAP",
    "Stream interrupted. No replay assumed, job state unknown.",
);
const TRANSPORT: Error = ("UPSTREAM", "Flow read failed. Job state unknown.");
const TIMEOUT: Error = ("WAIT_TIMEOUT", "Wait expired. Job state unknown.");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    #[serde(rename = "action")]
    _action: String,
    id: String,
    #[serde(alias = "runId")]
    run_id: Option<String>,
    namespace: Option<String>,
    wait_ms: Option<u64>,
}

struct Target {
    id: String,
    run: String,
    namespace: &'static str,
    path: String,
    wait: Duration,
}

impl Target {
    fn parse(params: Value) -> Result<Self, Error> {
        let args: Arguments = serde_json::from_value(params).map_err(|_| INVALID)?;
        let id = args.id;
        let run = args.run_id.unwrap_or_else(|| id.clone());
        for s in [&id, &run] {
            if s.is_empty()
                || s.len() > 256
                || s.bytes().all(|b| b == b'.')
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
            {
                return Err(INVALID);
            }
        }
        let (namespace, base) = match args.namespace.as_deref().unwrap_or(DEFAULT_RUNS_NAMESPACE) {
            DEFAULT_RUNS_NAMESPACE => (DEFAULT_RUNS_NAMESPACE, FLOW_ACTIVITIES_PATH),
            "gpu-jobs" => ("gpu-jobs", WORKER_ACTIVITIES_READ),
            _ => return Err(INVALID),
        };
        let wait = args.wait_ms.unwrap_or(25_000);
        if !(1..=43_200_000).contains(&wait) {
            return Err(INVALID);
        }
        Ok(Self {
            path: format!("{base}/{id}/{run}"),
            id,
            run,
            namespace,
            wait: Duration::from_millis(wait),
        })
    }

    fn receipt(&self, state: &str, source: &str) -> Value {
        json!({"id":self.id, "run_id":self.run, "namespace":self.namespace,
               "status":state, "terminal":true, "source":source})
    }
}

// A timeout never becomes a current status claim. The last verified observation
// and phase let an operator distinguish waiting on the job from an API stall.
struct Progress {
    phase: &'static str,
    observed: Option<&'static str>,
}

pub(super) async fn execute(api: &HanzoApi, params: Value) -> ToolResult {
    let mut progress = Progress {
        phase: "validate",
        observed: None,
    };
    let result = match Target::parse(params) {
        Ok(target) => tokio::time::timeout(target.wait, wait_for(api, &target, &mut progress))
            .await
            .unwrap_or(Err(TIMEOUT)),
        Err(e) => Err(e),
    };
    ToolResult::ok(match result {
        Ok(v) => envelope_ok(RESEARCH, ACTION, v),
        Err((code, message)) => {
            let mut out = envelope_err(RESEARCH, ACTION, code, message);
            out["meta"]["phase"] = json!(progress.phase);
            if let Some(observed) = progress.observed {
                out["meta"]["last_observed"] = json!(observed);
            }
            out
        }
    })
}

async fn request(req: RequestBuilder, mime: &str) -> Result<Response, Error> {
    let r = req
        .header(header::ACCEPT, mime)
        .send()
        .await
        .map_err(|_| TRANSPORT)?;
    match r.status().as_u16() {
        200 => {}
        401 | 403 => return Err(("ACCESS_DENIED", "Flow read denied. Job state unknown.")),
        404 => {
            return Err((
                "NOT_FOUND",
                "Flow endpoint or exact activity unavailable. Job state unknown.",
            ))
        }
        _ => return Err(TRANSPORT),
    }
    let content_type = r
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or_default();
    if !content_type.trim().eq_ignore_ascii_case(mime) {
        return Err((
            "BAD_CONTENT_TYPE",
            "Unexpected Flow content type. Job state unknown.",
        ));
    }
    Ok(r)
}

#[derive(Deserialize)]
struct Execution {
    #[serde(rename = "workflowId")]
    workflow: String,
    #[serde(rename = "runId")]
    run: String,
}

#[derive(Deserialize)]
struct Activity {
    execution: Execution,
    namespace: Option<String>,
    status: String,
}

async fn snapshot(req: RequestBuilder, target: &Target) -> Result<&'static str, Error> {
    let mut r = request(req, "application/json").await?;
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(|_| TRANSPORT)? {
        if chunk.len() > MAX_BODY - body.len() {
            return Err(SNAPSHOT);
        }
        body.extend_from_slice(&chunk);
    }
    let a: Activity = serde_json::from_slice(&body).map_err(|_| SNAPSHOT)?;
    if a.execution.workflow != target.id
        || a.execution.run != target.run
        || a.namespace
            .as_deref()
            .is_some_and(|ns| ns != target.namespace)
    {
        return Err(SNAPSHOT);
    }
    match a
        .status
        .strip_prefix("ACTIVITY_TASK_STATE_")
        .unwrap_or(&a.status)
    {
        "SCHEDULED" => Ok("SCHEDULED"),
        "STARTED" => Ok("STARTED"),
        "COMPLETED" => Ok("COMPLETED"),
        "CANCELED" => Ok("CANCELED"),
        "FAILED" => Ok("FAILED"),
        _ => Err(SNAPSHOT),
    }
}

// Only read envelope fields. In particular, do not deserialize job data into
// output or error objects. Workflow children can also emit activity.completed.
#[derive(Deserialize)]
struct Notice {
    kind: String,
    namespace: Option<String>,
    workflow_id: Option<String>,
    run_id: Option<String>,
}

#[derive(Default)]
struct Frames {
    line: Vec<u8>,
    data: String,
    event: String,
    bytes: usize,
    skip_lf: bool,
    started: bool,
}

impl Frames {
    // A blank line commits a frame. An EOF never commits an unfinished frame.
    fn wake(&mut self, bytes: &[u8], target: &Target) -> Result<bool, Error> {
        for &b in bytes {
            if std::mem::take(&mut self.skip_lf) && b == b'\n' {
                continue;
            }
            self.bytes += 1;
            if self.bytes > MAX_BODY {
                return Err(PROTOCOL);
            }
            if !matches!(b, b'\r' | b'\n') {
                self.line.push(b);
                continue;
            }
            self.skip_lf = b == b'\r';
            let s = std::str::from_utf8(&self.line).map_err(|_| PROTOCOL)?;
            let s = if std::mem::replace(&mut self.started, true) {
                s
            } else {
                s.strip_prefix('\u{feff}').unwrap_or(s)
            };
            if s.is_empty() {
                self.bytes = 0;
                if !self.data.is_empty() {
                    let n: Notice = serde_json::from_str(&self.data).map_err(|_| PROTOCOL)?;
                    if !self.event.is_empty() && self.event != n.kind {
                        return Err(PROTOCOL);
                    }
                    // A timed-out lease can be requeued by Tasks, as can a
                    // retrying attempt. Wait for a standalone terminal signal.
                    if n.namespace.as_deref() == Some(target.namespace)
                        && n.workflow_id.as_deref() == Some(&target.id)
                        && n.run_id.as_deref() == Some(&target.run)
                        && matches!(
                            n.kind.as_str(),
                            "activity.completed" | "activity.failed" | "activity.canceled"
                        )
                    {
                        return Ok(true);
                    }
                }
                self.event.clear();
                self.data.clear();
            } else {
                let (field, raw) = s.split_once(':').unwrap_or((s, ""));
                let value = raw.strip_prefix(' ').unwrap_or(raw);
                match field {
                    "data" => {
                        self.data.push_str(value);
                        self.data.push('\n');
                    }
                    "event" => {
                        self.event.clear();
                        self.event.push_str(value);
                    }
                    // No reconnect or cursor semantics on an unversioned feed.
                    _ => {}
                }
            }
            self.line.clear();
        }
        Ok(false)
    }
}

async fn wait_for(
    api: &HanzoApi,
    target: &Target,
    progress: &mut Progress,
) -> Result<Value, Error> {
    // Capture one bearer and one organization before either request starts.
    progress.phase = "credential";
    let login = api.clone();
    let token = tokio::task::spawn_blocking(move || login.require_key())
        .await
        .map_err(|_| TRANSPORT)?
        .map_err(|_| ("NO_API_KEY", "Sign in to Hanzo to receive job events."))?;
    let org = std::env::var("HANZO_ORG").unwrap_or_default();
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("hanzo-mcp/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| TRANSPORT)?;
    let get = |path: &str| {
        let req = client
            .get(format!("{}{path}", api.base_url().trim_end_matches('/')))
            .bearer_auth(&token);
        if org.trim().is_empty() {
            req
        } else {
            req.header("X-Org-Id", org.trim())
        }
    };
    progress.phase = "subscribe";
    let feed = get(FLOW_EVENTS_PATH)
        .header(header::CACHE_CONTROL, "no-cache")
        .query(&[
            ("namespace", target.namespace),
            ("workflow_id", target.id.as_str()),
            ("run_id", target.run.as_str()),
            ("view", "signals"),
        ]);
    // Subscribe first. An already-terminal job may have no future events.
    let mut stream = request(feed, "text/event-stream").await?;
    progress.phase = "initial";
    let initial = snapshot(get(&target.path), target).await?;
    if !matches!(initial, "SCHEDULED" | "STARTED") {
        return Ok(target.receipt(initial, "initial"));
    }
    progress.observed = Some(initial);
    progress.phase = "listening";
    let mut frames = Frames::default();
    while let Some(chunk) = stream.chunk().await.map_err(|_| GAP)? {
        if frames.wake(&chunk, target)? {
            drop(stream);
            progress.phase = "confirmation";
            let state = snapshot(get(&target.path), target).await?;
            if matches!(state, "SCHEDULED" | "STARTED") {
                progress.observed = Some(state);
                return Err((
                    "UNCONFIRMED_EVENT",
                    "Standalone job not confirmed terminal. Job state unknown.",
                ));
            }
            return Ok(target.receipt(state, "event_confirmed"));
        }
    }
    Err(GAP)
}

#[cfg(test)]
#[path = "science_events_tests.rs"]
mod tests;
