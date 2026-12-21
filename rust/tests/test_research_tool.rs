//! `research` end-to-end tests against loopback stand-in servers for:
//! - `/v1/ask` (deep cited SSE synthesis)
//! - `/v1/research/candidates` (Model Zoo specimen lineage, frontier, create, qualify, retract)
//! - `/v1/research/compare` (side-by-side paired run delta comparison)
//! - `/v1/flow/namespaces/runs` + `/v1/fleet/workers` (unified runs queue, schedules & fleet workers)

use std::collections::HashMap;
use std::sync::Arc;

use hanzo_mcp::hanzo_api::HanzoApi;
use hanzo_mcp::tools::ResearchTool;
use hanzo_mcp::{MCPTool, ToolRegistry, CANONICAL_TOOLS};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, OnceCell};
use tokio::task::JoinHandle;

/// Serialize tests that touch process-wide `HANZO_API_*` environment variables.
static ENV_LOCK: OnceCell<Mutex<()>> = OnceCell::const_new();

async fn env_guard() -> tokio::sync::MutexGuard<'static, ()> {
    ENV_LOCK
        .get_or_init(|| async { Mutex::new(()) })
        .await
        .lock()
        .await
}

/// One request as the stand-in server saw it.
#[derive(Debug, Clone)]
struct Seen {
    start: String,
    headers: HashMap<String, String>,
    body: Value,
}

async fn read_http_request(sock: &mut tokio::net::TcpStream) -> Seen {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head = loop {
        let n = sock.read(&mut buf).await.expect("read");
        assert!(n > 0, "client closed mid-request");
        raw.extend_from_slice(&buf[..n]);
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };

    let text = String::from_utf8_lossy(&raw[..head]).to_string();
    let mut lines = text.lines();
    let start = lines.next().unwrap_or_default().to_string();
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.to_lowercase(), v.to_string()))
        .collect();

    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while raw.len() < head + len {
        let n = sock.read(&mut buf).await.expect("read body");
        assert!(n > 0, "client closed mid-body");
        raw.extend_from_slice(&buf[..n]);
    }
    let body: Value = if len == 0 {
        Value::Null
    } else {
        serde_json::from_slice(&raw[head..head + len]).expect("json body")
    };

    Seen {
        start,
        headers,
        body,
    }
}

/// Serve `stream` as SSE to exactly one request, then report what that request
/// was. Returns the base URL to point `HANZO_API_BASE` at.
async fn serve_sse(stream: String) -> (String, JoinHandle<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));

    let task = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let seen = read_http_request(&mut sock).await;

        // `Connection: close` ends the stream at EOF — no chunk framing needed.
        sock.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        )
        .await
        .expect("write head");
        sock.write_all(stream.as_bytes())
            .await
            .expect("write stream");
        sock.shutdown().await.expect("shutdown");

        seen
    });

    (base, task)
}

/// Serve a sequence of JSON responses `(status, body)` and return every request seen.
async fn serve_json(responses: Vec<(u16, Value)>) -> (String, JoinHandle<Vec<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));

    let task = tokio::spawn(async move {
        let mut all = Vec::with_capacity(responses.len());
        for (status, resp_body) in responses {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let seen = read_http_request(&mut sock).await;
            all.push(seen);

            let bytes = serde_json::to_vec(&resp_body).expect("encode json");
            let reason = match status {
                200 => "OK",
                404 => "Not Found",
                500 => "Internal Server Error",
                _ => "Status",
            };
            let head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            );
            sock.write_all(head.as_bytes()).await.expect("write head");
            sock.write_all(&bytes).await.expect("write body");
            sock.shutdown().await.expect("shutdown");
        }
        all
    });

    (base, task)
}

fn tool_for(base: &str, key: &str) -> ResearchTool {
    let api = HanzoApi::from_env_override_for_test(base, Some(key));
    ResearchTool::with_api(api)
}

trait TestApiExt {
    fn from_env_override_for_test(base: &str, key: Option<&str>) -> HanzoApi;
}

impl TestApiExt for HanzoApi {
    fn from_env_override_for_test(base: &str, key: Option<&str>) -> HanzoApi {
        // Temporarily construct via env vars under the test harness lock.
        std::env::remove_var("HANZO_API_KEY_FILE");
        std::env::set_var("HANZO_API_BASE", base);
        match key {
            Some(k) => std::env::set_var("HANZO_API_KEY", k),
            None => std::env::remove_var("HANZO_API_KEY"),
        }
        HanzoApi::from_env()
    }
}

#[tokio::test]
async fn research_asks_the_one_door_and_folds_the_stream() {
    let _g = env_guard().await;
    let src = json!({
        "url": "https://clojure.org/about", "title": "Clojure", "snippet": "simple",
        "engine": "bing", "favicon": "https://f/c"
    });
    let stream = [
        json!({ "type": "status", "stage": "planning", "detail": "3 topics" }),
        json!({ "type": "sources", "sources": [src] }),
        json!({ "type": "status", "stage": "reading", "detail": "clojure.org" }),
        json!({ "type": "text", "delta": "Simple " }),
        json!({ "type": "text", "delta": "is not easy" }),
        json!({ "type": "follow_ups", "questions": ["Why?"] }),
        json!({ "type": "done", "answer": "Simple is not easy", "sources": [src] }),
    ]
    .iter()
    .map(|e| format!("data: {e}\n\n"))
    .collect::<String>()
        + "data: [DONE]\n\n";

    let (base, served) = serve_sse(stream).await;
    std::env::set_var("HANZO_API_BASE", &base);
    std::env::set_var("HANZO_API_KEY", "sk-test");

    let out = ToolRegistry::with_defaults()
        .execute(
            "research",
            json!({ "query": "is simple easy", "mode": "deep" }),
        )
        .await
        .expect("research executes");

    assert_eq!(out.content["ok"], true, "envelope: {}", out.content);
    let data = &out.content["data"];
    assert_eq!(data["answer"], "Simple is not easy");
    assert_eq!(data["query"], "is simple easy");
    assert_eq!(
        data["mode"], "research",
        "deep resolves to the live mode name"
    );
    assert_eq!(data["complete"], true);
    assert_eq!(data["follow_ups"], json!(["Why?"]));
    assert_eq!(
        data["sources"],
        json!([{ "url": "https://clojure.org/about", "title": "Clojure", "favicon": "https://f/c" }])
    );
    assert_eq!(out.content["meta"]["tool"], "research");

    let seen = served.await.expect("server");
    assert_eq!(seen.start, "POST /v1/ask HTTP/1.1");
    assert_eq!(
        seen.headers.get("accept").map(String::as_str),
        Some("text/event-stream")
    );
    assert_eq!(
        seen.headers.get("authorization").map(String::as_str),
        Some("Bearer sk-test")
    );
    assert_eq!(
        seen.body,
        json!({ "q": "is simple easy", "mode": "research" })
    );
}

#[tokio::test]
async fn research_is_advertised_with_its_schema_and_preserves_canonical_tools() {
    let registry = ToolRegistry::with_defaults();
    let advertised = registry.get_definitions();
    assert_eq!(
        advertised.len(),
        21,
        "must preserve exact 21 canonical tools"
    );
    assert_eq!(CANONICAL_TOOLS.len(), 21);

    let def = advertised
        .into_iter()
        .find(|d| d["name"] == "research")
        .expect("research is advertised to tools/list");
    let desc = def["description"].as_str().unwrap_or_default();
    assert!(desc.contains("/v1/flow"), "desc missing /v1/flow: {desc}");
    assert!(desc.contains("/v1/fleet"), "desc missing /v1/fleet: {desc}");
    assert!(desc.contains("/v1/research"), "desc missing /v1/research: {desc}");
    assert!(!desc.contains("/v1/workflow"), "desc leaked /v1/workflow: {desc}");
    assert!(!desc.contains("gpu-jobs"), "desc leaked gpu-jobs: {desc}");
    assert!(!desc.contains("/v1/compute/fleet"), "desc leaked /v1/compute/fleet: {desc}");
    assert_eq!(hanzo_mcp::tools::cloud_web::FLOW_EVENTS_PATH, "/v1/flow/events");
    assert_eq!(def["inputSchema"]["properties"]["query"]["type"], "string");
    assert_eq!(
        def["inputSchema"]["properties"]["mode"]["default"],
        "research"
    );
    assert_eq!(
        def["inputSchema"]["properties"]["action"]["default"],
        "search"
    );

    let actions: Vec<&str> = def["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .expect("action enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for expected in ["machines", "jobs", "schedule", "candidates", "compare", "dispatch", "cancel"] {
        assert!(
            actions.contains(&expected),
            "missing action {expected} in {actions:?}"
        );
    }
    assert!(!actions.contains(&"queue"), "one verb for the job queue: {actions:?}");
    assert!(!actions.contains(&"watch"), "watch is a top-level lifecycle verb: {actions:?}");
    assert_eq!(
        def["inputSchema"]["properties"]["limit"]["type"],
        "integer"
    );
    assert_eq!(
        def["inputSchema"]["properties"]["limit"]["minimum"],
        1
    );
}

#[tokio::test]
async fn research_candidates_lifecycle_list_frontier_create_qualify_retract() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        (
            200,
            json!({ "candidates": [{ "id": "cand-1", "family": "zen" }] }),
        ),
        (
            200,
            json!({ "frontier": [{ "id": "cand-1", "pareto": true }] }),
        ),
        (200, json!({ "id": "cand-2", "status": "proposed" })),
        (200, json!({ "id": "cand-2", "status": "qualified" })),
        (200, json!({ "id": "cand-2", "status": "retracted" })),
    ])
    .await;

    std::env::set_var("HANZO_ORG", "hanzo-science");
    let tool = tool_for(&base, "sk-cand-token");

    // 1. list with project + family filters
    let list = tool
        .execute(json!({ "action": "candidates", "project": "zoo", "family": "zen" }))
        .await
        .unwrap();
    assert_eq!(list.content["ok"], true);
    assert_eq!(list.content["meta"]["action"], "candidates");

    // 2. Pareto frontier
    let frontier = tool
        .execute(json!({
            "action": "candidates",
            "subaction": "frontier",
            "project": "zoo",
            "family": "zen"
        }))
        .await
        .unwrap();
    assert_eq!(frontier.content["ok"], true);
    assert_eq!(frontier.content["data"]["frontier"][0]["pareto"], true);

    // 3. create/register specimen
    let created = tool
        .execute(json!({
            "action": "candidates",
            "subaction": "create",
            "idempotency_key": "idem-cand-2",
            "body": { "family": "zen", "parent_id": "cand-1", "checkpoint": "ckpt-2" }
        }))
        .await
        .unwrap();
    assert_eq!(created.content["ok"], true);
    assert_eq!(created.content["data"]["id"], "cand-2");

    // 4. qualify
    let qualified = tool
        .execute(json!({
            "action": "candidates",
            "subaction": "qualify",
            "id": "cand-2",
            "body": { "gate": "mmlu-pro" }
        }))
        .await
        .unwrap();
    assert_eq!(qualified.content["ok"], true);

    // 5. retract
    let retracted = tool
        .execute(json!({
            "action": "candidates",
            "subaction": "retract",
            "id": "cand-2",
            "body": { "reason": "regression" }
        }))
        .await
        .unwrap();
    assert_eq!(retracted.content["ok"], true);

    std::env::remove_var("HANZO_ORG");

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 5);
    assert_eq!(
        seen[0].start,
        "GET /v1/research/candidates?project=zoo&family=zen HTTP/1.1"
    );
    assert_eq!(
        seen[1].start,
        "GET /v1/research/candidates/frontier?project=zoo&family=zen HTTP/1.1"
    );
    assert_eq!(seen[2].start, "POST /v1/research/candidates HTTP/1.1");
    assert_eq!(
        seen[2].headers.get("idempotency-key").map(String::as_str),
        Some("idem-cand-2")
    );
    assert_eq!(seen[2].body["family"], "zen");
    assert_eq!(
        seen[3].start,
        "POST /v1/research/candidates/cand-2/qualify HTTP/1.1"
    );
    assert_eq!(seen[3].body, json!({ "gate": "mmlu-pro" }));
    assert_eq!(
        seen[4].start,
        "POST /v1/research/candidates/cand-2/retract HTTP/1.1"
    );
    assert_eq!(seen[4].body, json!({ "reason": "regression" }));
    for req in &seen {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer sk-cand-token")
        );
        assert_eq!(
            req.headers.get("x-org-id").map(String::as_str),
            Some("hanzo-science")
        );
    }
}

#[tokio::test]
async fn research_compare_takes_baseline_and_candidate() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        (
            200,
            json!({ "comparable": true, "deltas": [{ "metric": "acc", "delta": 0.04 }] }),
        ),
        (
            200,
            json!({ "comparable": true, "deltas": [{ "metric": "acc", "delta": -0.01 }] }),
        ),
    ])
    .await;

    let tool = tool_for(&base, "sk-cmp");

    let r1 = tool
        .execute(json!({
            "action": "compare",
            "baseline": "run-base-1",
            "candidate": "run-cand-2",
            "project": "zen5"
        }))
        .await
        .unwrap();
    assert_eq!(r1.content["ok"], true);
    assert_eq!(r1.content["meta"]["action"], "compare");
    assert_eq!(r1.content["data"]["comparable"], true);

    let r2 = tool
        .execute(json!({
            "action": "compare",
            "baseline": "run-alpha",
            "candidate": "run-beta"
        }))
        .await
        .unwrap();
    assert_eq!(r2.content["ok"], true);
    let r3 = tool
        .execute(json!({ "action": "compare", "run_a": "run-alpha", "run_b": "run-beta" }))
        .await
        .unwrap();
    assert_eq!(r3.content["error"]["code"], "INVALID_ARGS", "run_a/run_b are not parameters: {}", r3.content);

    let seen = served.await.expect("server");
    assert_eq!(
        seen[0].start,
        "GET /v1/research/compare?a=run-base-1&b=run-cand-2&project=zen5 HTTP/1.1"
    );
    assert_eq!(
        seen[1].start,
        "GET /v1/research/compare?a=run-alpha&b=run-beta HTTP/1.1"
    );
    assert_eq!(
        seen[0].headers.get("authorization").map(String::as_str),
        Some("Bearer sk-cmp")
    );
}

#[tokio::test]
async fn research_jobs_machines_and_schedule_are_one_verb_each() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        // 1. jobs (default list): one summary per job
        (
            200,
            json!({ "activities": [{
                "execution": { "workflowId": "job-1", "runId": "run-real-1" },
                "status": "ACTIVITY_TASK_STATE_STARTED",
                "taskQueue": "queue:spark.p1",
                "startTime": "2026-12-01T00:00:00Z",
                "input": { "command": "uv run eval.py --suite gpqa" }
            }] }),
        ),
        // 2. machines
        (
            200,
            json!({ "workers": [{ "id": "spark", "status": "RUNNING" }, { "id": "evo", "status": "RUNNING" }] }),
        ),
        // 3. submit targeted P1 job
        (
            200,
            json!({ "activityId": "job-p1", "runId": "job-p1", "taskQueue": "queue:spark.p1" }),
        ),
        // 4. submit any-GPU P3 job
        (
            200,
            json!({ "activityId": "job-p3", "runId": "job-p3", "taskQueue": "queue:any.p3" }),
        ),
        // 5. cancel: POST cancel, run id taken to be the job id
        (
            200,
            json!({ "activityId": "job-1", "runId": "job-1", "status": "CANCELED" }),
        ),
        // 6. schedule (default list)
        (200, json!({ "schedules": [{ "id": "nightly-eval" }] })),
        // 7. schedule create
        (200, json!({ "id": "hourly-bench", "cron": "0 * * * *" })),
        // 8. schedule describe
        (200, json!({ "id": "hourly-bench" })),
        // 9. schedule pause
        (200, json!({})),
        // 10. schedule resume
        (200, json!({})),
        // 11. schedule delete
        (200, json!({})),
    ])
    .await;

    let tool = tool_for(&base, "sk-gpu-token");

    // 1. default subaction -> list, `{namespace, count, fetched, truncated, data}` of summaries
    let ls = tool.execute(json!({ "action": "jobs" })).await.unwrap();
    assert_eq!(ls.content["ok"], true);
    assert_eq!(ls.content["meta"]["action"], "jobs");
    assert_eq!(ls.content["data"]["namespace"], "runs");
    assert_eq!(ls.content["data"]["count"], 1);
    assert_eq!(ls.content["data"]["fetched"], 1);
    assert_eq!(ls.content["data"]["truncated"], false);
    assert_eq!(ls.content["data"]["data"][0]["id"], "job-1");
    assert_eq!(ls.content["data"]["data"][0]["status"], "STARTED");
    assert!(ls.content["data"]["data"][0].get("command").is_none(), "a summary carries no command");

    // 2. machines, `{count, data}`
    let machines = tool.execute(json!({ "action": "machines" })).await.unwrap();
    assert_eq!(machines.content["ok"], true);
    assert_eq!(machines.content["meta"]["action"], "machines");
    assert_eq!(machines.content["data"]["count"], 2);
    assert_eq!(machines.content["data"]["data"][1]["id"], "evo");

    // 3. submit targeted P1 with full hardware + research metadata
    let sub1 = tool
        .execute(json!({
            "action": "jobs",
            "subaction": "submit",
            "id": "job-p1",
            "target": "dev_0123456789abcdef0123456789abcdef",
            "class": "p1",
            "command": "uv run eval.py --suite gpqa",
            "required_backend": "cuda",
            "memory_gb": 96,
            "disk_gb": 200,
            "max_compute_seconds": 3600,
            "candidate_id": "cand-42",
            "study_id": "study-7",
            "benchmark": "gpqa",
            "sync_cloud": true,
            "idempotency_key": "idem-p1"
        }))
        .await
        .unwrap();
    assert_eq!(sub1.content["ok"], true);

    // 4. submit any-GPU P3
    let sub2 = tool
        .execute(json!({
            "action": "jobs",
            "subaction": "submit",
            "id": "job-p3",
            "class": "p3",
            "command": "python train.py",
            "memory_gb": 8
        }))
        .await
        .unwrap();
    assert_eq!(sub2.content["ok"], true);

    // 5. cancel (the run id is the job id unless the queue says otherwise)
    let cancelled = tool
        .execute(json!({
            "action": "jobs",
            "subaction": "cancel",
            "id": "job-1",
            "reason": "superseded"
        }))
        .await
        .unwrap();
    assert_eq!(cancelled.content["ok"], true);
    assert_eq!(cancelled.content["data"]["status"], "CANCELED");

    // 7. schedule lists by default
    let sched_ls = tool.execute(json!({ "action": "schedule" })).await.unwrap();
    assert_eq!(sched_ls.content["ok"], true);
    assert_eq!(sched_ls.content["meta"]["action"], "schedule");

    // 8. schedule create
    let sched_create = tool
        .execute(json!({
            "action": "schedule",
            "subaction": "create",
            "body": { "id": "hourly-bench", "cron": "0 * * * *", "taskQueue": "queue:any.p4" }
        }))
        .await
        .unwrap();
    assert_eq!(sched_create.content["ok"], true);

    // 9-12. one schedule: describe, pause, resume, delete
    for sub in ["describe", "pause", "resume", "delete"] {
        let r = tool
            .execute(json!({ "action": "schedule", "subaction": sub, "id": "hourly-bench", "reason": "maintenance" }))
            .await
            .unwrap();
        assert_eq!(r.content["ok"], true, "schedule {sub}: {}", r.content);
    }

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 11);
    assert_eq!(
        seen[0].start,
        "GET /v1/flow/namespaces/runs/activities?pageSize=200 HTTP/1.1"
    );
    assert_eq!(
        seen[1].start,
        "GET /v1/fleet/workers HTTP/1.1"
    );
    assert_eq!(
        seen[2].start,
        "POST /v1/flow/namespaces/runs/activities HTTP/1.1"
    );
    assert_eq!(
        seen[2].headers.get("idempotency-key").map(String::as_str),
        Some("idem-p1")
    );
    assert_eq!(seen[2].body["activityId"], "job-p1");
    assert_eq!(seen[2].body["runId"], "job-p1");
    assert_eq!(seen[2].body["taskQueue"], "queue:dev_0123456789abcdef0123456789abcdef.p1");
    assert_eq!(seen[2].body["activityType"]["name"], "hanzod.run");
    assert_eq!(seen[2].body["startToCloseTimeout"], "3600s");
    assert_eq!(
        seen[2].body["input"]["command"],
        "uv run eval.py --suite gpqa"
    );
    assert_eq!(seen[2].body["input"]["class"], "p1");
    assert_eq!(seen[2].body["input"]["target"], "dev_0123456789abcdef0123456789abcdef");
    assert_eq!(seen[2].body["input"]["required_backend"], "cuda");
    assert_eq!(seen[2].body["input"]["memory_gb"], 96.0);
    assert_eq!(seen[2].body["input"]["disk_gb"], 200.0);
    assert_eq!(seen[2].body["input"]["max_compute_seconds"], 3600);
    assert_eq!(seen[2].body["input"]["candidate_id"], "cand-42");
    assert_eq!(seen[2].body["input"]["study_id"], "study-7");
    assert_eq!(seen[2].body["input"]["benchmark"], "gpqa");
    assert_eq!(seen[2].body["input"]["sync_cloud"], true);

    assert_eq!(
        seen[3].start,
        "POST /v1/flow/namespaces/runs/activities HTTP/1.1"
    );
    assert_eq!(seen[3].body["taskQueue"], "queue:any.p3");
    assert_eq!(seen[3].body["input"]["command"], "python train.py");
    assert_eq!(seen[3].body["activityType"]["name"], "hanzod.run");

    assert_eq!(
        seen[4].start,
        "POST /v1/flow/namespaces/runs/activities/job-1/job-1/cancel HTTP/1.1"
    );
    assert_eq!(seen[4].body, json!({ "reason": "superseded" }));

    assert_eq!(
        seen[5].start,
        "GET /v1/flow/namespaces/runs/schedules HTTP/1.1"
    );
    assert_eq!(
        seen[6].start,
        "POST /v1/flow/namespaces/runs/schedules HTTP/1.1"
    );
    assert_eq!(seen[6].body["id"], "hourly-bench");
    assert_eq!(
        seen[7].start,
        "GET /v1/flow/namespaces/runs/schedules/hourly-bench HTTP/1.1"
    );
    assert_eq!(
        seen[8].start,
        "POST /v1/flow/namespaces/runs/schedules/hourly-bench/pause HTTP/1.1"
    );
    assert_eq!(seen[8].body, json!({ "note": "maintenance" }));
    assert_eq!(
        seen[9].start,
        "POST /v1/flow/namespaces/runs/schedules/hourly-bench/unpause HTTP/1.1"
    );
    assert_eq!(
        seen[10].start,
        "DELETE /v1/flow/namespaces/runs/schedules/hourly-bench HTTP/1.1"
    );

    for req in &seen {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer sk-gpu-token")
        );
    }
}

#[tokio::test]
async fn research_rejects_invalid_subactions_and_missing_required_args() {
    let _g = env_guard().await;
    // Unreachable port: validation errors must never issue a network request.
    let tool = tool_for("http://127.0.0.1:1", "sk-validate");

    let cases = vec![
        (
            json!({ "action": "candidates", "subaction": "bogus" }),
            "candidates",
        ),
        (
            json!({ "action": "candidates", "subaction": "ls" }),
            "candidates",
        ),
        (
            json!({ "action": "candidates", "subaction": "propose", "body": { "family": "zen" } }),
            "candidates",
        ),
        (json!({ "action": "watch" }), "watch"),
        (json!({ "action": "jobs", "subaction": "watch" }), "jobs"),
        (json!({ "action": "jobs", "subaction": "enqueue", "command": "echo hi" }), "jobs"),
        (
            json!({ "action": "candidates", "subaction": "create" }),
            "candidates",
        ),
        (
            json!({ "action": "candidates", "subaction": "qualify" }),
            "candidates",
        ),
        (
            json!({ "action": "candidates", "subaction": "retract" }),
            "candidates",
        ),
        (
            json!({ "action": "compare", "baseline": "only-one" }),
            "compare",
        ),
        (json!({ "action": "jobs", "subaction": "nope" }), "jobs"),
        (json!({ "action": "jobs", "subaction": "ls" }), "jobs"),
        (json!({ "action": "jobs", "subaction": "get", "id": "job-1" }), "jobs"),
        (json!({ "action": "queue" }), "queue"),
        (json!({ "action": "leaderboard" }), "leaderboard"),
        (json!({ "action": "dispatch", "subaction": "cancel", "id": "x" }), "dispatch"),
        (json!({ "action": "schedule", "subaction": "nope" }), "schedule"),
        (json!({ "action": "schedule", "subaction": "describe" }), "schedule"),
        (json!({ "action": "schedule", "subaction": "create" }), "schedule"),
        (json!({ "action": "jobs", "subaction": "get" }), "jobs"),
        (json!({ "action": "jobs", "subaction": "cancel" }), "jobs"),
        (
            json!({ "action": "jobs", "subaction": "submit", "class": "p9", "command": "echo hi" }),
            "jobs",
        ),
        (
            json!({ "action": "jobs", "subaction": "submit", "class": "p1" }),
            "jobs",
        ),
        (
            json!({ "action": "jobs", "subaction": "submit", "command": "echo hi", "max_compute_seconds": 0 }),
            "jobs",
        ),
        (
            json!({ "action": "jobs", "subaction": "submit", "command": "echo hi", "target": "../bad" }),
            "jobs",
        ),
        (
            json!({ "action": "jobs", "subaction": "submit", "command": "echo hi" }),
            "jobs",
        ),
        (
            json!({ "action": "jobs", "subaction": "submit", "command": "echo hi", "memory_gb": 1.5 }),
            "jobs",
        ),
        (
            json!({ "action": "jobs", "subaction": "submit", "command": "echo hi", "kind": "hanzod.run" }),
            "jobs",
        ),
    ];

    for (params, expected_action) in cases {
        let res = tool.execute(params.clone()).await.unwrap();
        assert_eq!(res.content["ok"], false, "expected error for {params}");
        assert_eq!(res.content["error"]["code"], "INVALID_ARGS", "for {params}");
        assert_eq!(
            res.content["meta"]["action"], expected_action,
            "for {params}"
        );
    }
}

#[tokio::test]
async fn research_names_the_verb_for_a_word_that_is_none() {
    let _g = env_guard().await;
    let tool = tool_for("http://127.0.0.1:1", "sk-verbs");
    for (action, hint) in [("queue", "use `jobs`"), ("fleet", "use `machines`"), ("get", "use `status`"), ("leaderboard", "use `correlate`")] {
        let res = tool.execute(json!({ "action": action })).await.unwrap();
        let said = res.content["error"]["message"].as_str().unwrap_or_default();
        assert!(!said.contains('\n'), "{said}");
        assert!(said.starts_with(&format!("research: no verb `{action}`; {hint}. Verbs: studies, runs, machines, jobs, schedule")), "{said}");
    }
    let res = tool.execute(json!({ "action": "frobnicate" })).await.unwrap();
    let said = res.content["error"]["message"].as_str().unwrap_or_default();
    assert!(said.starts_with("research: no verb `frobnicate`. Verbs: studies"), "{said}");
}

#[tokio::test]
async fn research_reports_no_api_key_when_unauthenticated() {
    let _g = env_guard().await;
    // Construct with isolated empty home/bin so local CLI login cannot leak in.
    let tmp = tempfile::tempdir().unwrap();
    let prev_home = std::env::var("HOME").ok();
    let prev_key = std::env::var("HANZO_API_KEY").ok();
    let prev_user_key = std::env::var("HANZO_USER_KEY").ok();
    let prev_api_key = std::env::var("API_KEY").ok();
    let prev_token = std::env::var("HANZO_TOKEN").ok();
    for k in ["HANZO_API_KEY", "HANZO_USER_KEY", "API_KEY", "HANZO_TOKEN"] {
        std::env::remove_var(k);
    }
    std::env::set_var("HOME", tmp.path());

    // Only assert NO_API_KEY when no CLI binary sits beside the test binary.
    let api = HanzoApi::from_env();
    let _keep_tmp = Arc::new(tmp);
    let tool = ResearchTool::with_api(api);
    let res = tool
        .execute(json!({ "action": "jobs" }))
        .await
        .unwrap();

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    }
    if let Some(v) = prev_key {
        std::env::set_var("HANZO_API_KEY", v);
    }
    if let Some(v) = prev_user_key {
        std::env::set_var("HANZO_USER_KEY", v);
    }
    if let Some(v) = prev_api_key {
        std::env::set_var("API_KEY", v);
    }
    if let Some(v) = prev_token {
        std::env::set_var("HANZO_TOKEN", v);
    }

    assert_eq!(res.content["ok"], false);
    assert_eq!(res.content["error"]["code"], "NO_API_KEY");
}

#[tokio::test]
async fn research_provenance_autostamp_and_correlate_end_to_end() {
    let _g = env_guard().await;

    let prev_model = std::env::var("HANZO_AGENT_MODEL").ok();
    let prev_harness = std::env::var("HANZO_AGENT_HARNESS").ok();
    let prev_group = std::env::var("HANZO_EXPERIMENT_GROUP").ok();
    std::env::set_var("HANZO_AGENT_MODEL", "gpt6.3-astra");
    std::env::set_var("HANZO_AGENT_HARNESS", "codex");
    std::env::set_var("HANZO_EXPERIMENT_GROUP", "arena-2026-q4");

    let (base, server) = serve_json(vec![
        (200, json!({ "recorded": 1, "canonical": 1 })),
        (200, json!({ "data": [], "total": 0 })),
        (
            200,
            json!({
                "experiment_group": "arena-2026-q4",
                "metric": "pass@1",
                "baseline": "zen7/hanzo-dev",
                "total_runs": 4,
                "total_groups": 4,
                "groups": [
                    { "rank": 1, "agent_model": "antigravity", "agent_harness": "antigravity", "mean_score": 0.91 },
                    { "rank": 2, "agent_model": "fable-5.2", "agent_harness": "claude-code", "mean_score": 0.85 },
                    { "rank": 3, "agent_model": "gpt6.3-astra", "agent_harness": "codex", "mean_score": 0.82 },
                    { "rank": 4, "agent_model": "zen7", "agent_harness": "hanzo-dev", "mean_score": 0.78 }
                ]
            }),
        ),
        (200, json!({ "activityId": "gpu-1", "status": "queued" })),
    ])
    .await;

    let tool = tool_for(&base, "hk-test-key");
    let ctx = hanzo_mcp::context::Ctx::default().with_client_info("antigravity@2.0");

    // 1. action=start auto-stamps agent_model, agent_harness, mcp_client (from MCP initialize clientInfo),
    //    experiment_group, and auto-generates a collision-free id when omitted.
    let res = tool
        .execute_with(
            json!({
                "action": "start",
                "kind": "run",
                "body": {
                    "runs": [{
                        "benchmark": "swe_bench_verified",
                        "system": "gpt6.3-astra",
                        "questions": 100,
                        "answered": 100,
                        "ended": "2026-12-18T10:00:00Z",
                        "measures": [{ "category": "all", "metric": "pass@1", "value": 0.82 }]
                    }]
                }
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(res.content["ok"], true, "start envelope: {}", res.content);

    // 2. action=runs forwards agent_model, agent_harness, mcp_client, experiment_group filters.
    let res = tool
        .execute_with(
            json!({
                "action": "runs",
                "agent_model": "fable-5.2",
                "agent_harness": "claude-code",
                "experiment_group": "arena-2026-q4"
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(res.content["ok"], true, "runs envelope: {}", res.content);

    // 3. action=correlate (also aliased as leaderboard / compare_agents) hits GET /v1/research/correlate.
    let res = tool
        .execute_with(
            json!({
                "action": "correlate",
                "experiment_group": "arena-2026-q4",
                "benchmark": "swe_bench_verified",
                "baseline_model": "zen7",
                "baseline_harness": "hanzo-dev"
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(res.content["ok"], true, "correlate envelope: {}", res.content);
    assert_eq!(res.content["data"]["groups"][0]["agent_model"], "antigravity");

    // 4. action=jobs subaction=submit stamps provenance into GPU job input.
    let res = tool
        .execute_with(
            json!({
                "action": "jobs",
                "subaction": "submit",
                "target": "any",
                "class": "p2",
                "command": "python eval.py",
                "memory_gb": 8,
                "benchmark": "swe_bench_verified"
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(res.content["ok"], true, "jobs submit envelope: {}", res.content);

    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 4);

    // Verify stamped POST /v1/research/runs payload.
    assert!(seen[0].start.starts_with("POST /v1/research/runs "));
    let run0 = &seen[0].body["runs"][0];
    assert_eq!(run0["agent_model"], "gpt6.3-astra");
    assert_eq!(run0["agent_harness"], "codex");
    assert_eq!(run0["mcp_client"], "antigravity@2.0");
    assert_eq!(run0["experiment_group"], "arena-2026-q4");
    assert!(
        run0["id"].as_str().is_some_and(|s| s.starts_with("swe_bench_verified-gpt6.3-astra-")),
        "expected auto-generated run id, got {:?}",
        run0["id"]
    );

    // Verify GET /v1/research/runs query string.
    assert!(seen[1].start.contains("agent_model=fable-5.2"), "got {}", seen[1].start);
    assert!(seen[1].start.contains("agent_harness=claude-code"), "got {}", seen[1].start);
    assert!(seen[1].start.contains("experiment_group=arena-2026-q4"), "got {}", seen[1].start);

    // Verify GET /v1/research/correlate query string.
    assert!(seen[2].start.starts_with("GET /v1/research/correlate?"), "got {}", seen[2].start);
    assert!(seen[2].start.contains("experiment_group=arena-2026-q4"), "got {}", seen[2].start);
    assert!(seen[2].start.contains("baseline_model=zen7"), "got {}", seen[2].start);

    // Verify GPU queue submit input provenance.
    let qin = &seen[3].body["input"];
    assert_eq!(qin["agent_model"], "gpt6.3-astra");
    assert_eq!(qin["agent_harness"], "codex");
    assert_eq!(qin["mcp_client"], "antigravity@2.0");
    assert_eq!(qin["experiment_group"], "arena-2026-q4");

    match prev_model {
        Some(v) => std::env::set_var("HANZO_AGENT_MODEL", v),
        None => std::env::remove_var("HANZO_AGENT_MODEL"),
    }
    match prev_harness {
        Some(v) => std::env::set_var("HANZO_AGENT_HARNESS", v),
        None => std::env::remove_var("HANZO_AGENT_HARNESS"),
    }
    match prev_group {
        Some(v) => std::env::set_var("HANZO_EXPERIMENT_GROUP", v),
        None => std::env::remove_var("HANZO_EXPERIMENT_GROUP"),
    }
}

#[tokio::test]
async fn research_dispatch_and_cancel_wire_contract() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        (
            200,
            json!({
                "id": "disp-101",
                "scheduler_id": "sched-99",
                "ledger_receipt_id": "rcpt-42",
                "ledger_receipt_sha256": "deadbeef0123456789",
                "status": "queued",
                "budget_micro_usd": 500000,
                "timeout_seconds": 900,
                "deduplicated": false
            }),
        ),
        (
            200,
            json!({
                "id": "disp-101",
                "status": "cancelled"
            }),
        ),
    ])
    .await;

    let tool = tool_for(&base, "sk-dispatch-token");

    let dispatched = tool
        .execute(json!({
            "action": "dispatch",
            "kind": "bench",
            "repo": "hanzoai/mcp",
            "ref": "main",
            "command": "cargo test -j 4",
            "study_id": "study-p0",
            "experiment_id": "exp-p0",
            "budget_micro_usd": 500000,
            "timeout_seconds": 900,
            "idempotency_key": "idem-disp-101"
        }))
        .await
        .unwrap();
    assert_eq!(dispatched.content["ok"], true, "{}", dispatched.content);
    assert_eq!(dispatched.content["meta"]["action"], "dispatch");
    assert_eq!(dispatched.content["data"]["scheduler_id"], "sched-99");
    assert_eq!(dispatched.content["data"]["ledger_receipt_id"], "rcpt-42");
    assert_eq!(
        dispatched.content["data"]["ledger_receipt_sha256"],
        "deadbeef0123456789"
    );
    assert_eq!(dispatched.content["data"]["deduplicated"], false);

    let cancelled = tool
        .execute(json!({
            "action": "cancel",
            "id": "disp-101",
            "reason": "budget exceeded"
        }))
        .await
        .unwrap();
    assert_eq!(cancelled.content["ok"], true, "{}", cancelled.content);
    assert_eq!(cancelled.content["meta"]["action"], "cancel");
    assert_eq!(cancelled.content["data"]["status"], "cancelled");

    // `cancel` is the one way: a dispatch with a subaction is refused and sends nothing.
    let cancelled_sub = tool
        .execute(json!({
            "action": "dispatch",
            "subaction": "cancel",
            "id": "disp-102",
            "kind": "bench",
            "command": "echo hi"
        }))
        .await
        .unwrap();
    assert_eq!(cancelled_sub.content["error"]["code"], "INVALID_ARGS", "{}", cancelled_sub.content);
    assert!(
        cancelled_sub.content["error"]["message"].as_str().unwrap().contains("use the `cancel` action"),
        "{}",
        cancelled_sub.content
    );

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].start, "POST /v1/research/dispatch HTTP/1.1");
    assert_eq!(
        seen[0].headers.get("idempotency-key").map(String::as_str),
        Some("idem-disp-101")
    );
    let mut sent = seen[0].body.clone();
    let filed_by = sent.as_object_mut().unwrap().remove("scientist");
    assert!(filed_by.is_some_and(|who| who.is_object()), "a dispatch says which agent filed it: {}", seen[0].body);
    assert_eq!(
        sent,
        json!({
            "kind": "bench",
            "repo": "hanzoai/mcp",
            "ref": "main",
            "command": "cargo test -j 4",
            "study_id": "study-p0",
            "experiment_id": "exp-p0",
            "budget_micro_usd": 500000,
            "timeout_seconds": 900,
            "idempotency_key": "idem-disp-101"
        })
    );
    assert_eq!(
        seen[1].start,
        "POST /v1/research/dispatch/disp-101/cancel HTTP/1.1"
    );
    assert_eq!(seen[1].body, json!({ "reason": "budget exceeded" }));

    // Validation errors must fail locally without hitting the network.
    let bad_tool = tool_for("http://127.0.0.1:1", "sk-dispatch-token");
    for params in [
        json!({ "action": "dispatch", "kind": "invalid", "command": "echo hi" }),
        json!({ "action": "dispatch", "kind": "test" }),
        json!({ "action": "dispatch", "kind": "test", "command": "echo hi", "budget_micro_usd": 0 }),
        json!({ "action": "dispatch", "kind": "test", "command": "echo hi", "budget_micro_usd": -5 }),
        json!({ "action": "dispatch", "kind": "test", "command": "echo hi", "timeout_seconds": 0 }),
        json!({ "action": "cancel" }),
        json!({ "action": "cancel", "id": "../escape" }),
    ] {
        let res = bad_tool.execute(params.clone()).await.unwrap();
        assert_eq!(res.content["ok"], false, "for {params}");
        assert_eq!(res.content["error"]["code"], "INVALID_ARGS", "for {params}");
    }
}

#[tokio::test]
async fn research_rereads_credential_file_on_rotation_and_fails_closed_when_missing() {
    let _g = env_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let cred_file = dir.path().join("run-credential");
    std::fs::write(&cred_file, "tok-research-1\n").unwrap();

    let (base, served) = serve_json(vec![
        (
            200,
            json!({
                "id": "disp-rot-1",
                "scheduler_id": "sched-1",
                "ledger_receipt_id": "rcpt-1",
                "ledger_receipt_sha256": "aaa111",
                "status": "queued",
                "budget_micro_usd": 500000,
                "timeout_seconds": 900,
                "deduplicated": false
            }),
        ),
        (200, json!({ "id": "disp-rot-1", "status": "cancelled" })),
    ])
    .await;

    std::env::set_var("HANZO_API_BASE", &base);
    std::env::set_var("HANZO_API_KEY", "sk-stale-env-never-used");
    std::env::set_var("HANZO_API_KEY_FILE", &cred_file);

    let tool = ResearchTool::with_api(HanzoApi::from_env());

    // Call 1 uses initial token from HANZO_API_KEY_FILE.
    let r1 = tool
        .execute(json!({
            "action": "dispatch",
            "kind": "test",
            "repo": "hanzoai/mcp",
            "command": "cargo test -j 4",
            "budget_micro_usd": 500000
        }))
        .await
        .unwrap();
    assert_eq!(r1.content["ok"], true, "{}", r1.content);

    // Atomically rotate the credential file.
    let next_file = dir.path().join("run-credential.next");
    std::fs::write(&next_file, "tok-research-2\n").unwrap();
    std::fs::rename(&next_file, &cred_file).unwrap();

    // Call 2 uses rotated token on the SAME tool instance.
    let r2 = tool
        .execute(json!({
            "action": "cancel",
            "id": "disp-rot-1"
        }))
        .await
        .unwrap();
    assert_eq!(r2.content["ok"], true, "{}", r2.content);

    // Whitespace-only credential file fails closed without hitting server or falling back.
    std::fs::write(&cred_file, "  \n\t ").unwrap();
    let r_ws = tool
        .execute(json!({
            "action": "dispatch",
            "kind": "test",
            "repo": "hanzoai/mcp",
            "command": "cargo test -j 4"
        }))
        .await
        .unwrap();
    assert_eq!(r_ws.content["ok"], false, "{}", r_ws.content);
    assert_eq!(r_ws.content["error"]["code"], "NO_API_KEY", "{}", r_ws.content);
    assert!(
        r_ws.content["error"]["message"]
            .as_str()
            .unwrap()
            .contains("empty"),
        "{}",
        r_ws.content
    );

    // Missing credential file fails closed without hitting server or falling back.
    std::fs::remove_file(&cred_file).unwrap();
    let r_missing = tool
        .execute(json!({
            "action": "dispatch",
            "kind": "test",
            "repo": "hanzoai/mcp",
            "command": "cargo test -j 4"
        }))
        .await
        .unwrap();
    assert_eq!(r_missing.content["ok"], false, "{}", r_missing.content);
    assert_eq!(
        r_missing.content["error"]["code"],
        "NO_API_KEY",
        "{}",
        r_missing.content
    );
    assert!(
        r_missing.content["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot read run credential file"),
        "{}",
        r_missing.content
    );

    std::env::remove_var("HANZO_API_KEY_FILE");

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0].headers.get("authorization").map(String::as_str),
        Some("Bearer tok-research-1")
    );
    assert_eq!(
        seen[1].headers.get("authorization").map(String::as_str),
        Some("Bearer tok-research-2")
    );
}

#[tokio::test]
async fn research_status_resolves_run_then_study_then_job_in_order() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        // Case 1: run hit -> stops immediately without touching studies or jobs
        (
            200,
            json!({ "data": [{ "id": "run-1", "completion": "complete" }], "total": 1 }),
        ),
        // Case 2: run empty -> falls back to study hit
        (200, json!({ "data": [], "total": 0 })),
        (
            200,
            json!({ "data": [{ "id": "study-7", "title": "Parity Study" }] }),
        ),
        // Case 3: run 404, research study empty, science study 404 -> the job: its own id as run id 404s,
        // so the queue is listed to find the run id, then the job is described
        (404, json!({ "error": "not found" })),
        (200, json!({ "data": [] })),
        (404, json!({ "detail": "study not found", "status": 404 })),
        (404, json!({ "error": "not found" })),
        (
            200,
            json!({ "activities": [{
                "execution": { "workflowId": "job-9", "runId": "wf-run-9" },
                "status": "ACTIVITY_TASK_STATE_STARTED"
            }] }),
        ),
        (
            200,
            json!({
                "execution": { "workflowId": "job-9", "runId": "wf-run-9" },
                "status": "ACTIVITY_TASK_STATE_STARTED",
                "input": { "command": "echo hi" }
            }),
        ),
        // Case 4: all miss -> NOT_FOUND
        (404, json!({ "error": "not found" })),
        (404, json!({ "error": "not found" })),
        (404, json!({ "detail": "study not found", "status": 404 })),
        (404, json!({ "error": "not found" })),
        (200, json!({ "activities": [] })),
    ])
    .await;

    let tool = tool_for(&base, "sk-status-token");

    // 1. Run resolution preserves existing fields and tags kind="run"
    let r_run = tool
        .execute(json!({ "action": "status", "id": "run-1", "project": "zen" }))
        .await
        .unwrap();
    assert_eq!(r_run.content["ok"], true, "{}", r_run.content);
    assert_eq!(r_run.content["data"]["kind"], "run");
    assert_eq!(r_run.content["data"]["id"], "run-1");
    assert_eq!(r_run.content["data"]["data"]["id"], "run-1");

    // 2. Study fallback
    let r_study = tool
        .execute(json!({ "action": "status", "id": "study-7" }))
        .await
        .unwrap();
    assert_eq!(r_study.content["ok"], true, "{}", r_study.content);
    assert_eq!(r_study.content["data"]["kind"], "study");
    assert_eq!(r_study.content["data"]["data"]["id"], "study-7");

    // 3. Job fallback
    let r_job = tool
        .execute(json!({ "action": "status", "id": "job-9" }))
        .await
        .unwrap();
    assert_eq!(r_job.content["ok"], true, "{}", r_job.content);
    assert_eq!(r_job.content["data"]["kind"], "job");
    assert_eq!(r_job.content["data"]["id"], "job-9");
    assert_eq!(r_job.content["data"]["data"]["id"], "job-9");
    assert_eq!(r_job.content["data"]["data"]["status"], "STARTED");
    assert!(
        r_job.content["data"]["data"].get("input").is_none(),
        "a job is a summary unless `full`: {}",
        r_job.content
    );

    // 4. Not found across all three
    let r_miss = tool
        .execute(json!({ "action": "status", "id": "missing-id" }))
        .await
        .unwrap();
    assert_eq!(r_miss.content["ok"], false, "{}", r_miss.content);
    assert_eq!(r_miss.content["error"]["code"], "NOT_FOUND");

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 14);
    assert_eq!(
        seen[0].start,
        "GET /v1/research/runs?id=run-1&project=zen HTTP/1.1"
    );
    assert_eq!(seen[1].start, "GET /v1/research/runs?id=study-7 HTTP/1.1");
    assert_eq!(
        seen[2].start,
        "GET /v1/research/studies?id=study-7 HTTP/1.1"
    );
    assert_eq!(seen[3].start, "GET /v1/research/runs?id=job-9 HTTP/1.1");
    assert_eq!(seen[4].start, "GET /v1/research/studies?id=job-9 HTTP/1.1");
    assert_eq!(
        seen[5].start,
        "GET /v1/science/studies/job-9 HTTP/1.1"
    );
    assert_eq!(
        seen[6].start,
        "GET /v1/flow/namespaces/runs/activities/job-9/job-9 HTTP/1.1"
    );
    assert_eq!(
        seen[7].start,
        "GET /v1/flow/namespaces/runs/activities?pageSize=200 HTTP/1.1"
    );
    assert_eq!(
        seen[8].start,
        "GET /v1/flow/namespaces/runs/activities/job-9/wf-run-9 HTTP/1.1"
    );
    assert_eq!(
        seen[9].start,
        "GET /v1/research/runs?id=missing-id HTTP/1.1"
    );
    assert_eq!(
        seen[10].start,
        "GET /v1/research/studies?id=missing-id HTTP/1.1"
    );
    assert_eq!(
        seen[11].start,
        "GET /v1/science/studies/missing-id HTTP/1.1"
    );
    assert_eq!(
        seen[12].start,
        "GET /v1/flow/namespaces/runs/activities/missing-id/missing-id HTTP/1.1"
    );
    assert_eq!(
        seen[13].start,
        "GET /v1/flow/namespaces/runs/activities?pageSize=200 HTTP/1.1"
    );
}

#[tokio::test]
async fn research_status_unwraps_upstream_and_resolves_science_studies() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        // 1. Wrapped `upstream` envelope from /v1/science/runs proxy
        (
            200,
            json!({
                "source": "/v1/research/runs",
                "upstream": {
                    "data": [{ "id": "run-up-1", "benchmark": "gpqa" }],
                    "total": 1
                }
            }),
        ),
        // 2. Science study ID: runs returns unrelated item (HTTP 200), research studies empty -> falls back to /v1/science/studies/{id}
        (
            200,
            json!({
                "source": "/v1/research/runs",
                "upstream": { "data": [{ "id": "other-run" }], "total": 1 }
            }),
        ),
        (200, json!({ "data": [], "total": 0 })),
        (
            200,
            json!({
                "id": "kai2-routing-jev116-dev-v1",
                "programId": "kai",
                "mode": "exploratory"
            }),
        ),
        // 3. `runs` with `limit` truncates wrapped `upstream.data`
        (
            200,
            json!({
                "source": "/v1/research/runs",
                "upstream": {
                    "data": [{ "id": "r1" }, { "id": "r2" }, { "id": "r3" }],
                    "total": 3
                }
            }),
        ),
    ])
    .await;

    let tool = tool_for(&base, "sk-science-status");

    let r_run = tool
        .execute(json!({ "action": "status", "id": "run-up-1" }))
        .await
        .unwrap();
    assert_eq!(r_run.content["ok"], true, "{}", r_run.content);
    assert_eq!(r_run.content["data"]["kind"], "run");
    assert_eq!(r_run.content["data"]["id"], "run-up-1");
    assert_eq!(r_run.content["data"]["data"]["id"], "run-up-1");

    let r_sci = tool
        .execute(json!({ "action": "status", "id": "kai2-routing-jev116-dev-v1" }))
        .await
        .unwrap();
    assert_eq!(r_sci.content["ok"], true, "{}", r_sci.content);
    assert_eq!(r_sci.content["data"]["kind"], "study");
    assert_eq!(r_sci.content["data"]["id"], "kai2-routing-jev116-dev-v1");

    let r_lim = tool
        .execute(json!({ "action": "runs", "limit": 2 }))
        .await
        .unwrap();
    assert_eq!(r_lim.content["ok"], true, "{}", r_lim.content);
    assert_eq!(
        r_lim.content["data"]["upstream"]["data"].as_array().unwrap().len(),
        2
    );

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 5);
    assert_eq!(seen[0].start, "GET /v1/research/runs?id=run-up-1 HTTP/1.1");
    assert_eq!(
        seen[1].start,
        "GET /v1/research/runs?id=kai2-routing-jev116-dev-v1 HTTP/1.1"
    );
    assert_eq!(
        seen[2].start,
        "GET /v1/research/studies?id=kai2-routing-jev116-dev-v1 HTTP/1.1"
    );
    assert_eq!(
        seen[3].start,
        "GET /v1/science/studies/kai2-routing-jev116-dev-v1 HTTP/1.1"
    );
    assert_eq!(seen[4].start, "GET /v1/research/runs?limit=2 HTTP/1.1");
}

#[tokio::test]
async fn research_limit_applies_to_runs_studies_jobs_and_ledger() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        (
            200,
            json!({ "data": [{"id":"r1"},{"id":"r2"},{"id":"r3"},{"id":"r4"}], "total": 4 }),
        ),
        (
            200,
            json!({ "data": [{"id":"s1"},{"id":"s2"},{"id":"s3"}] }),
        ),
        (
            200,
            json!({ "activities": [{"activityId":"j1"},{"activityId":"j2"},{"activityId":"j3"}] }),
        ),
        (
            200,
            json!({ "activities": [{"activityId":"j1"},{"activityId":"j2"}] }),
        ),
        (
            200,
            json!({ "data": [{"id":"e1"},{"id":"e2"},{"id":"e3"}] }),
        ),
    ])
    .await;

    let tool = tool_for(&base, "sk-limit-token");

    let runs = tool
        .execute(json!({ "action": "runs", "limit": 2 }))
        .await
        .unwrap();
    assert_eq!(runs.content["ok"], true, "{}", runs.content);
    assert_eq!(runs.content["data"]["data"].as_array().unwrap().len(), 2);

    let studies = tool
        .execute(json!({ "action": "studies", "limit": 2 }))
        .await
        .unwrap();
    assert_eq!(studies.content["ok"], true, "{}", studies.content);
    assert_eq!(studies.content["data"]["data"].as_array().unwrap().len(), 2);

    // jobs defaults cleanly to listing jobs and honors limit
    let jobs = tool
        .execute(json!({ "action": "jobs", "limit": 2 }))
        .await
        .unwrap();
    assert_eq!(jobs.content["ok"], true, "{}", jobs.content);
    assert_eq!(jobs.content["meta"]["action"], "jobs");
    assert_eq!(jobs.content["data"]["data"].as_array().unwrap().len(), 2);
    assert_eq!(jobs.content["data"]["count"], 2);

    // jobs with no subaction and no limit lists all jobs
    let jobs_default = tool.execute(json!({ "action": "jobs" })).await.unwrap();
    assert_eq!(jobs_default.content["ok"], true, "{}", jobs_default.content);
    assert_eq!(
        jobs_default.content["data"]["data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let ledger = tool
        .execute(json!({ "action": "ledger", "limit": 1 }))
        .await
        .unwrap();
    assert_eq!(ledger.content["ok"], true, "{}", ledger.content);
    assert_eq!(ledger.content["data"]["data"].as_array().unwrap().len(), 1);

    // limit=0 rejected locally without network
    let bad = tool
        .execute(json!({ "action": "runs", "limit": 0 }))
        .await
        .unwrap();
    assert_eq!(bad.content["ok"], false);
    assert_eq!(bad.content["error"]["code"], "INVALID_ARGS");

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 5);
    assert_eq!(seen[0].start, "GET /v1/research/runs?limit=2 HTTP/1.1");
    assert_eq!(seen[1].start, "GET /v1/research/studies?limit=2 HTTP/1.1");
    assert_eq!(
        seen[2].start,
        "GET /v1/flow/namespaces/runs/activities?pageSize=200 HTTP/1.1"
    );
    assert_eq!(
        seen[3].start,
        "GET /v1/flow/namespaces/runs/activities?pageSize=200 HTTP/1.1"
    );
    assert_eq!(seen[4].start, "GET /v1/research/evidence?limit=1 HTTP/1.1");
}

const EVO_ONLINE: &str = "dev_00000000000000000000000000000e01";
const EVO_OFFLINE: &str = "dev_00000000000000000000000000000e02";
const EVO_DESKTOP: &str = "dev_00000000000000000000000000000e03";
const DGX_A: &str = "dev_00000000000000000000000000000d01";
const DGX_B: &str = "dev_00000000000000000000000000000d02";
const MAC_OFFLINE: &str = "src_00000000000000000000000000000a01";

fn devices() -> Value {
    json!({ "devices": [
        { "id": EVO_OFFLINE, "name": "evo", "state": "offline" },
        { "id": EVO_DESKTOP, "name": "evo", "state": "online", "kind": "desktop" },
        { "id": EVO_ONLINE, "name": "EVO", "state": "online", "kind": "node", "fleet": true },
        { "id": DGX_A, "name": "dgx", "state": "online" },
        { "id": DGX_B, "name": "dgx", "state": "online" },
        { "id": MAC_OFFLINE, "name": "mac", "state": "offline" }
    ] })
}

fn submit(target: &str) -> Value {
    json!({
        "action": "jobs", "subaction": "submit", "class": "p2", "target": target,
        "command": "echo hi", "kind": "hanzod.run", "memory_gb": 1
    })
}

#[tokio::test]
async fn research_jobs_submit_names_a_machine_only_by_its_device_id() {
    let _g = env_guard().await;
    let ok = json!({ "activityId": "job", "runId": "job" });
    let (base, served) = serve_json(vec![
        (200, devices()), // evo -> its online fleet node, not its online desktop
        (200, ok.clone()),
        (200, devices()), // dgx -> two online devices
        (200, devices()), // nope -> no device
        (200, ok.clone()), // a device id is used as given
        (200, ok.clone()), // a source id too
        (200, ok.clone()), // any
        (200, devices()), // mac -> its only device, offline
        (200, ok.clone()),
    ])
    .await;
    let tool = tool_for(&base, "sk-devices");

    let res = tool.execute(submit("Evo")).await.unwrap();
    assert_eq!(res.content["ok"], true, "{}", res.content);

    let res = tool.execute(submit("dgx")).await.unwrap();
    assert_eq!(res.content["ok"], false);
    assert_eq!(res.content["error"]["code"], "INVALID_ARGS");
    let msg = res.content["error"]["message"].as_str().unwrap();
    assert!(msg.contains(DGX_A) && msg.contains(DGX_B), "{msg}");

    let res = tool.execute(submit("nope")).await.unwrap();
    assert_eq!(res.content["ok"], false);
    assert_eq!(res.content["error"]["code"], "INVALID_ARGS");
    let msg = res.content["error"]["message"].as_str().unwrap();
    assert!(msg.contains("nope") && msg.contains(EVO_ONLINE) && msg.contains(MAC_OFFLINE), "{msg}");

    for target in [DGX_A, MAC_OFFLINE, "any"] {
        let res = tool.execute(submit(target)).await.unwrap();
        assert_eq!(res.content["ok"], true, "{target}: {}", res.content);
    }

    let res = tool.execute(submit("mac")).await.unwrap();
    assert_eq!(res.content["ok"], true, "{}", res.content);

    let seen = served.await.expect("server");
    let starts: Vec<&str> = seen.iter().map(|r| r.start.as_str()).collect();
    assert_eq!(starts[0], "GET /v1/devices?scope=all HTTP/1.1");
    assert_eq!(seen[1].body["taskQueue"], format!("queue:{EVO_ONLINE}.p2"));
    assert_eq!(seen[1].body["input"]["target"], EVO_ONLINE);
    assert_eq!(starts[2], "GET /v1/devices?scope=all HTTP/1.1");
    assert_eq!(starts[3], "GET /v1/devices?scope=all HTTP/1.1");
    assert_eq!(seen[4].body["taskQueue"], format!("queue:{DGX_A}.p2"));
    assert_eq!(seen[5].body["taskQueue"], format!("queue:{MAC_OFFLINE}.p2"));
    assert_eq!(seen[6].body["taskQueue"], "queue:any.p2");
    assert_eq!(starts[7], "GET /v1/devices?scope=all HTTP/1.1");
    assert_eq!(seen[8].body["taskQueue"], format!("queue:{MAC_OFFLINE}.p2"));
    assert_eq!(seen.len(), 9);
    for req in &seen {
        assert!(
            !req.body["taskQueue"].as_str().is_some_and(|q| q.contains("evo") || q.contains("dgx") || q.contains("mac")),
            "a machine name reached a queue: {}",
            req.body
        );
    }
}

#[tokio::test]
async fn research_dispatch_names_a_machine_by_device_id_and_says_who_filed_it() {
    let _g = env_guard().await;
    let ok = json!({ "id": "dsp_1", "status": "queued" });
    let (base, served) = serve_json(vec![(200, devices()), (200, ok.clone()), (200, ok.clone())]).await;
    let tool = tool_for(&base, "sk-dispatch-device");
    let dispatch = |extra: Value| {
        let mut args = json!({ "action": "dispatch", "kind": "test", "repo": "hanzoai/mcp", "command": "true" });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        args
    };

    let res = tool.execute(dispatch(json!({ "target": "Evo" }))).await.unwrap();
    assert_eq!(res.content["ok"], true, "{}", res.content);
    let res = tool.execute(dispatch(json!({}))).await.unwrap();
    assert_eq!(res.content["ok"], true, "{}", res.content);

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].start, "GET /v1/devices?scope=all HTTP/1.1");
    assert_eq!(seen[1].start, "POST /v1/research/dispatch HTTP/1.1");
    assert_eq!(seen[1].body["target"], EVO_ONLINE);
    assert!(seen[1].body["scientist"].is_object(), "{}", seen[1].body);
    assert!(seen[2].body.get("target").is_none(), "an untargeted dispatch names no machine: {}", seen[2].body);
}

#[tokio::test]
async fn research_attributes_runs_experiments_and_jobs_to_agent_and_machine() {
    let _g = env_guard().await;
    let names = [
        "HANZO_AGENT_MODEL", "AGENT_MODEL", "HANZO_AGENT_HARNESS", "AGENT_HARNESS",
        "HANZO_MCP_CLIENT", "HANZO_EXPERIMENT_GROUP", "HANZO_MACHINE",
    ];
    let prev: Vec<Option<String>> = names.iter().map(|n| std::env::var(n).ok()).collect();
    for n in names {
        std::env::remove_var(n);
    }
    std::env::set_var("HANZO_MACHINE", "evo-test");

    let ok = json!({ "recorded": 1 });
    let (base, served) = serve_json(vec![
        (200, ok.clone()), // run with nothing declared
        (200, ok.clone()), // run with its own by
        (200, ok.clone()), // run with its own harness and model
        (200, ok.clone()), // run with a declared scientist
        (200, ok.clone()), // experiment
        (200, ok.clone()), // experiment that names its machine
        (200, ok.clone()), // job with nothing declared
        (200, ok.clone()), // job with a declared agent_id
    ])
    .await;
    let tool = tool_for(&base, "sk-attribution");
    let ctx = hanzo_mcp::context::Ctx::default().with_client_info("antigravity-client@v1.0.0");
    let run = |extra: Value| {
        let mut row = json!({
            "id": "r", "benchmark": "b", "system": "zen7", "questions": 1, "answered": 1,
            "measures": [{ "category": "all", "metric": "pass@1", "value": 1.0 }]
        });
        row.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!({ "action": "start", "kind": "run", "body": { "runs": [row] } })
    };

    let mut replies = Vec::new();
    for params in [
        run(json!({})),
        run(json!({ "by": "{\"agent_id\":\"codex\"}" })),
        run(json!({ "agent_harness": "claude-code", "agent_model": "fable-5.2" })),
        run(json!({ "scientist": { "model": "gpt6.3-astra" } })),
        json!({ "action": "start", "kind": "experiment", "body": { "id": "e1", "subject": "s", "kind": "k" } }),
        json!({ "action": "start", "kind": "experiment", "body": { "id": "e2", "subject": "s", "meta": { "machine": "dgx", "note": "n" } } }),
        json!({ "action": "jobs", "subaction": "submit", "target": "any", "command": "echo hi", "memory_gb": 1 }),
        json!({ "action": "jobs", "subaction": "submit", "target": "any", "command": "echo hi", "memory_gb": 1,
               "scientist": { "agent_id": "researcher-01" } }),
    ] {
        replies.push(tool.execute_with(params, &ctx).await.unwrap());
    }
    let seen = served.await.expect("server");

    for (reply, req) in replies.iter().zip(&seen) {
        assert_eq!(reply.content["ok"], true, "{}: {}", req.body, reply.content);
    }
    let by = |i: usize| -> Value {
        serde_json::from_str(seen[i].body["runs"][0]["by"].as_str().expect("by is a string")).expect("by is json")
    };

    // 0: nothing declared: the harness comes from clientInfo, the machine from HANZO_MACHINE.
    let row = &seen[0].body["runs"][0];
    assert_eq!(row["agent_harness"], "antigravity");
    assert_eq!(row["mcp_client"], "antigravity-client@v1.0.0");
    assert_eq!(
        by(0),
        json!({
            "schema": "scientist/v1", "agent_id": "antigravity", "harness": "antigravity", "model": "unknown",
            "mcp_client": "antigravity-client@v1.0.0", "mcp_version": env!("CARGO_PKG_VERSION"),
            "worker": "evo-test", "protocol": "agent-attribution-v1", "source": "derived"
        })
    );

    // 1: a caller's by is never touched.
    assert_eq!(seen[1].body["runs"][0]["by"], "{\"agent_id\":\"codex\"}");

    // 2: explicit harness and model win over the client.
    assert_eq!(seen[2].body["runs"][0]["agent_harness"], "claude-code");
    let derived = by(2);
    assert_eq!(derived["agent_id"], "claude-code");
    assert_eq!(derived["model"], "fable-5.2");
    assert_eq!(derived["worker"], "evo-test");

    // 3: a declared scientist is kept and the machine is added.
    let declared = by(3);
    assert_eq!(declared["model"], "gpt6.3-astra");
    assert_eq!(declared["source"], "declared");
    assert_eq!(declared["worker"], "evo-test");

    // 4, 5: an experiment carries agent_* on top and the machine in meta, unless it names one.
    let exp = &seen[4].body["experiments"][0];
    assert_eq!(exp["agent_harness"], "antigravity");
    assert_eq!(exp["meta"]["machine"], "evo-test");
    let exp = &seen[5].body["experiments"][0];
    assert_eq!(exp["meta"]["machine"], "dgx");
    assert_eq!(exp["meta"]["note"], "n");

    // 6: a job gets only the scientist keys the schema allows, filled from the client; the worker is cloud's to add.
    let who = &seen[6].body["input"]["scientist"];
    assert_eq!(who["agent_id"], "antigravity");
    assert_eq!(who["harness"], "antigravity");
    assert_eq!(who["protocol"], "agent-attribution-v1");
    assert!(who.get("worker").is_none() && who.get("mcp_client").is_none(), "{who}");

    // 7: a declared agent_id stays, the harness still fills in.
    let who = &seen[7].body["input"]["scientist"];
    assert_eq!(who["agent_id"], "researcher-01");
    assert_eq!(who["harness"], "antigravity");

    for (n, v) in names.iter().zip(prev) {
        match v {
            Some(v) => std::env::set_var(n, v),
            None => std::env::remove_var(n),
        }
    }
}

#[tokio::test]
async fn research_derives_the_harness_from_the_client_name_and_falls_back_to_the_hostname() {
    let _g = env_guard().await;
    let names = ["HANZO_AGENT_HARNESS", "AGENT_HARNESS", "HANZO_MCP_CLIENT", "HANZO_MACHINE"];
    let prev: Vec<Option<String>> = names.iter().map(|n| std::env::var(n).ok()).collect();
    for n in names {
        std::env::remove_var(n);
    }

    let clients = [
        ("claude-code@2.1.0", "claude-code"),
        ("codex-mcp-client@0.5.0", "codex"),
        ("agy-cli@1.0.0", "antigravity"),
        ("gemini-cli-mcp-client@0.1.0", "gemini"),
        ("hanzo-mcp-cli@1.1.45", "hanzo-dev"),
        ("cursor-vscode@1.0.0", "cursor"),
        ("Acme Runner@3", "acme-runner"),
    ];
    let (base, served) = serve_json(vec![(200, json!({ "recorded": 1 })); clients.len() + 1]).await;
    let tool = tool_for(&base, "sk-harness");
    let start = json!({
        "action": "start", "kind": "run",
        "body": { "id": "r", "benchmark": "b", "system": "zen7", "questions": 1, "answered": 1 }
    });
    for (client, _) in clients {
        let ctx = hanzo_mcp::context::Ctx::default().with_client_info(client);
        let res = tool.execute_with(start.clone(), &ctx).await.unwrap();
        assert_eq!(res.content["ok"], true, "{client}: {}", res.content);
    }
    let res = tool.execute_with(start, &hanzo_mcp::context::Ctx::default()).await.unwrap();
    assert_eq!(res.content["ok"], true, "{}", res.content);

    let seen = served.await.expect("server");
    for (req, (client, harness)) in seen.iter().zip(clients) {
        assert_eq!(req.body["runs"][0]["agent_harness"], harness, "{client}");
    }
    // No client, no harness: nothing is invented; the machine is still the hostname.
    let last = &seen[clients.len()].body["runs"][0];
    assert!(last.get("agent_harness").is_none(), "{last}");
    let who: Value = serde_json::from_str(last["by"].as_str().unwrap()).unwrap();
    assert_eq!(who["worker"].as_str().map(str::is_empty), Some(false), "{who}");
    assert_eq!(who["harness"], "unknown");

    for (n, v) in names.iter().zip(prev) {
        match v {
            Some(v) => std::env::set_var(n, v),
            None => std::env::remove_var(n),
        }
    }
}
