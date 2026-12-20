//! `research` end-to-end tests against loopback stand-in servers for:
//! - `/v1/ask` (deep cited SSE synthesis)
//! - `/v1/research/candidates` (Model Zoo specimen lineage, frontier, create, qualify, retract)
//! - `/v1/research/compare` (side-by-side paired run delta comparison)
//! - `/v1/workflow/namespaces/{gpu-jobs|fleet}` (unified fleet GPU queue & schedules)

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
async fn research_is_advertised_with_its_schema_and_preserves_19_canonical_tools() {
    let registry = ToolRegistry::with_defaults();
    let advertised = registry.get_definitions();
    assert_eq!(
        advertised.len(),
        19,
        "must preserve exact 19 canonical tools"
    );
    assert_eq!(CANONICAL_TOOLS.len(), 19);

    let def = advertised
        .into_iter()
        .find(|d| d["name"] == "research")
        .expect("research is advertised to tools/list");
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
    for expected in ["candidates", "compare", "queue", "dispatch", "cancel"] {
        assert!(
            actions.contains(&expected),
            "missing action {expected} in {actions:?}"
        );
    }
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
async fn research_compare_supports_baseline_candidate_and_run_a_run_b() {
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
            "run_a": "run-alpha",
            "run_b": "run-beta"
        }))
        .await
        .unwrap();
    assert_eq!(r2.content["ok"], true);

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
async fn research_queue_ls_fleet_get_submit_cancel_and_schedules() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        // 1. default ls
        (
            200,
            json!({ "activities": [{ "activityId": "job-1", "runId": "run-real-1" }] }),
        ),
        // 2. fleet
        (
            200,
            json!({ "activities": [{ "activityId": "spark", "status": "RUNNING" }] }),
        ),
        // 3. get: direct lookup 404 -> list activities -> fetch by resolved runId
        (404, json!({ "error": "not found" })),
        (
            200,
            json!({ "activities": [{ "activityId": "job-1", "runId": "run-real-1" }] }),
        ),
        (
            200,
            json!({ "activityId": "job-1", "runId": "run-real-1", "status": "RUNNING" }),
        ),
        // 4. submit targeted P1 job
        (
            200,
            json!({ "activityId": "job-p1", "runId": "job-p1", "taskQueue": "queue:spark.p1" }),
        ),
        // 5. submit any-GPU P3 job
        (
            200,
            json!({ "activityId": "job-p3", "runId": "job-p3", "taskQueue": "queue:any.p3" }),
        ),
        // 6. cancel: direct lookup 404 -> list activities -> POST cancel
        (404, json!({ "error": "not found" })),
        (
            200,
            json!({ "activities": [{ "activityId": "job-1", "runId": "run-real-1" }] }),
        ),
        (
            200,
            json!({ "activityId": "job-1", "runId": "run-real-1", "status": "CANCELED" }),
        ),
        // 7. list schedules
        (200, json!({ "schedules": [{ "id": "nightly-eval" }] })),
        // 8. create schedule
        (200, json!({ "id": "hourly-bench", "cron": "0 * * * *" })),
    ])
    .await;

    let tool = tool_for(&base, "sk-gpu-token");

    // 1. default subaction -> ls
    let ls = tool.execute(json!({ "action": "queue" })).await.unwrap();
    assert_eq!(ls.content["ok"], true);
    assert_eq!(ls.content["meta"]["action"], "queue");

    // 2. fleet
    let fleet = tool
        .execute(json!({ "action": "queue", "subaction": "fleet" }))
        .await
        .unwrap();
    assert_eq!(fleet.content["ok"], true);

    // 3. get (404 on job-1/job-1, resolves runId from list, returns raw with full=true)
    let got = tool
        .execute(json!({ "action": "queue", "subaction": "get", "id": "job-1", "full": true }))
        .await
        .unwrap();
    assert_eq!(got.content["ok"], true);
    assert_eq!(got.content["data"]["runId"], "run-real-1");

    // 4. submit targeted P1 with full hardware + research metadata
    let sub1 = tool
        .execute(json!({
            "action": "queue",
            "subaction": "submit",
            "id": "job-p1",
            "target": "spark",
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

    // 5. submit any-GPU P3
    let sub2 = tool
        .execute(json!({
            "action": "queue",
            "subaction": "submit",
            "id": "job-p3",
            "class": "p3",
            "command": "python train.py",
            "memory_gb": 8
        }))
        .await
        .unwrap();
    assert_eq!(sub2.content["ok"], true);

    // 6. cancel (resolves runId cleanly after 404 on direct path)
    let cancelled = tool
        .execute(json!({
            "action": "queue",
            "subaction": "cancel",
            "id": "job-1",
            "reason": "superseded"
        }))
        .await
        .unwrap();
    assert_eq!(cancelled.content["ok"], true);
    assert_eq!(cancelled.content["data"]["status"], "CANCELED");

    // 7. schedules list
    let sched_ls = tool
        .execute(json!({ "action": "queue", "subaction": "schedules" }))
        .await
        .unwrap();
    assert_eq!(sched_ls.content["ok"], true);

    // 8. schedule create
    let sched_create = tool
        .execute(json!({
            "action": "queue",
            "subaction": "schedule",
            "body": { "id": "hourly-bench", "cron": "0 * * * *", "taskQueue": "queue:any.p4" }
        }))
        .await
        .unwrap();
    assert_eq!(sched_create.content["ok"], true);

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 12);
    assert_eq!(
        seen[0].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities?pageSize=200 HTTP/1.1"
    );
    assert_eq!(
        seen[1].start,
        "GET /v1/compute/fleet/workers HTTP/1.1"
    );
    assert_eq!(
        seen[2].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities/job-1/job-1 HTTP/1.1"
    );
    assert_eq!(
        seen[3].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities?pageSize=200 HTTP/1.1"
    );
    assert_eq!(
        seen[4].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities/job-1/run-real-1 HTTP/1.1"
    );

    assert_eq!(
        seen[5].start,
        "POST /v1/workflow/namespaces/gpu-jobs/activities HTTP/1.1"
    );
    assert_eq!(
        seen[5].headers.get("idempotency-key").map(String::as_str),
        Some("idem-p1")
    );
    assert_eq!(seen[5].body["activityId"], "job-p1");
    assert_eq!(seen[5].body["runId"], "job-p1");
    assert_eq!(seen[5].body["taskQueue"], "queue:spark.p1");
    assert_eq!(seen[5].body["activityType"]["name"], "hanzod.run");
    assert_eq!(seen[5].body["startToCloseTimeout"], "3600s");
    assert_eq!(
        seen[5].body["input"]["command"],
        "uv run eval.py --suite gpqa"
    );
    assert_eq!(seen[5].body["input"]["class"], "p1");
    assert_eq!(seen[5].body["input"]["target"], "spark");
    assert_eq!(seen[5].body["input"]["required_backend"], "cuda");
    assert_eq!(seen[5].body["input"]["memory_gb"], 96.0);
    assert_eq!(seen[5].body["input"]["disk_gb"], 200.0);
    assert_eq!(seen[5].body["input"]["max_compute_seconds"], 3600);
    assert_eq!(seen[5].body["input"]["candidate_id"], "cand-42");
    assert_eq!(seen[5].body["input"]["study_id"], "study-7");
    assert_eq!(seen[5].body["input"]["benchmark"], "gpqa");
    assert_eq!(seen[5].body["input"]["sync_cloud"], true);

    assert_eq!(
        seen[6].start,
        "POST /v1/workflow/namespaces/gpu-jobs/activities HTTP/1.1"
    );
    assert_eq!(seen[6].body["taskQueue"], "queue:any.p3");
    assert_eq!(seen[6].body["input"]["command"], "python train.py");
    assert_eq!(seen[6].body["activityType"]["name"], "hanzod.run");

    assert_eq!(
        seen[7].start,
        "POST /v1/workflow/namespaces/gpu-jobs/activities/job-1/job-1/cancel HTTP/1.1"
    );
    assert_eq!(
        seen[8].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities?pageSize=200 HTTP/1.1"
    );
    assert_eq!(
        seen[9].start,
        "POST /v1/workflow/namespaces/gpu-jobs/activities/job-1/run-real-1/cancel HTTP/1.1"
    );
    assert_eq!(seen[9].body, json!({ "reason": "superseded" }));

    assert_eq!(
        seen[10].start,
        "GET /v1/workflow/namespaces/gpu-jobs/schedules HTTP/1.1"
    );
    assert_eq!(
        seen[11].start,
        "POST /v1/workflow/namespaces/gpu-jobs/schedules HTTP/1.1"
    );
    assert_eq!(seen[11].body["id"], "hourly-bench");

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
        (json!({ "action": "queue", "subaction": "nope" }), "queue"),
        (json!({ "action": "queue", "subaction": "get" }), "queue"),
        (json!({ "action": "queue", "subaction": "cancel" }), "queue"),
        (
            json!({ "action": "queue", "subaction": "submit", "class": "p9", "command": "echo hi" }),
            "queue",
        ),
        (
            json!({ "action": "queue", "subaction": "submit", "class": "p1" }),
            "queue",
        ),
        (
            json!({ "action": "queue", "subaction": "submit", "command": "echo hi", "max_compute_seconds": 0 }),
            "queue",
        ),
        (
            json!({ "action": "queue", "subaction": "submit", "command": "echo hi", "target": "../bad" }),
            "queue",
        ),
        (
            json!({ "action": "queue", "subaction": "submit", "command": "echo hi" }),
            "queue",
        ),
        (
            json!({ "action": "queue", "subaction": "submit", "command": "echo hi", "memory_gb": 1.5 }),
            "queue",
        ),
        (
            json!({ "action": "queue", "subaction": "submit", "command": "echo hi", "kind": "hanzod.run" }),
            "queue",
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
        .execute(json!({ "action": "queue", "subaction": "ls" }))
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

    // 4. action=queue subaction=submit stamps provenance into GPU job input.
    let res = tool
        .execute_with(
            json!({
                "action": "queue",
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
    assert_eq!(res.content["ok"], true, "queue submit envelope: {}", res.content);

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
        (
            200,
            json!({
                "id": "disp-102",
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

    let cancelled_sub = tool
        .execute(json!({
            "action": "dispatch",
            "subaction": "cancel",
            "id": "disp-102"
        }))
        .await
        .unwrap();
    assert_eq!(cancelled_sub.content["ok"], true, "{}", cancelled_sub.content);

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].start, "POST /v1/research/dispatch HTTP/1.1");
    assert_eq!(
        seen[0].headers.get("idempotency-key").map(String::as_str),
        Some("idem-disp-101")
    );
    assert_eq!(
        seen[0].body,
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
    assert_eq!(
        seen[2].start,
        "POST /v1/research/dispatch/disp-102/cancel HTTP/1.1"
    );
    assert_eq!(seen[2].body, json!({}));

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
async fn research_status_falls_back_from_run_to_study_and_job() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        // 1. Run ID found directly
        (200, json!({ "total": 1, "data": [{ "id": "run-1", "completion": "complete" }] })),
        // 2. Study ID: runs?id=study-1 returns empty {total:0, data:null} -> studies?id=study-1 -> runs?study=study-1
        (200, json!({ "total": 0, "data": null })),
        (200, json!({ "total": 1, "data": [{ "id": "study-1", "title": "Parity Study" }] })),
        (
            200,
            json!({
                "total": 2,
                "data": [
                    { "id": "r1", "benchmark": "gpqa", "completion": "complete" },
                    { "id": "r2", "benchmark": "gpqa", "completion": "partial" }
                ]
            }),
        ),
        // 3. Job ID: runs empty -> studies empty -> workflow activities lookup
        (200, json!({ "total": 0, "data": [] })),
        (200, json!({ "total": 0, "data": null })),
        (
            200,
            json!({
                "execution": { "workflowId": "gpu-job-9", "runId": "gpu-job-9" },
                "status": "ACTIVITY_TASK_STATE_STARTED",
                "taskQueue": "queue:van.p2",
                "startTime": "2026-12-20T00:00:00Z"
            }),
        ),
    ])
    .await;

    let tool = tool_for(&base, "sk-status");

    // 1. Run hit
    let run_res = tool
        .execute(json!({ "action": "status", "id": "run-1" }))
        .await
        .unwrap();
    assert_eq!(run_res.content["ok"], true, "{}", run_res.content);
    assert_eq!(run_res.content["data"]["kind"], "run");
    assert_eq!(run_res.content["data"]["data"][0]["id"], "run-1");

    // 2. Study fallback with runs_summary
    let study_res = tool
        .execute(json!({ "action": "status", "id": "study-1", "project": "science" }))
        .await
        .unwrap();
    assert_eq!(study_res.content["ok"], true, "{}", study_res.content);
    assert_eq!(study_res.content["data"]["kind"], "study");
    assert_eq!(study_res.content["data"]["data"][0]["id"], "study-1");
    assert_eq!(study_res.content["data"]["runs_summary"]["total"], 2);
    assert_eq!(
        study_res.content["data"]["runs_summary"]["by_completion"]["complete"],
        1
    );
    assert_eq!(
        study_res.content["data"]["runs_summary"]["by_completion"]["partial"],
        1
    );

    // 3. Job fallback in workflow activities
    let job_res = tool
        .execute(json!({ "action": "status", "id": "gpu-job-9" }))
        .await
        .unwrap();
    assert_eq!(job_res.content["ok"], true, "{}", job_res.content);
    assert_eq!(job_res.content["data"]["kind"], "job");
    assert_eq!(job_res.content["data"]["id"], "gpu-job-9");
    assert_eq!(job_res.content["data"]["status"], "STARTED");

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 7);
    assert_eq!(seen[0].start, "GET /v1/research/runs?id=run-1 HTTP/1.1");
    assert_eq!(
        seen[1].start,
        "GET /v1/research/runs?id=study-1&project=science HTTP/1.1"
    );
    assert_eq!(
        seen[2].start,
        "GET /v1/research/studies?id=study-1&project=science HTTP/1.1"
    );
    assert_eq!(
        seen[3].start,
        "GET /v1/research/runs?study=study-1&project=science HTTP/1.1"
    );
    assert_eq!(seen[4].start, "GET /v1/research/runs?id=gpu-job-9 HTTP/1.1");
    assert_eq!(seen[5].start, "GET /v1/research/studies?id=gpu-job-9 HTTP/1.1");
    assert_eq!(
        seen[6].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities/gpu-job-9/gpu-job-9 HTTP/1.1"
    );
}

#[tokio::test]
async fn research_limit_is_forwarded_and_sliced_on_studies_runs_jobs_ledger() {
    let _g = env_guard().await;
    let five_rows = |prefix: &str| {
        json!({
            "total": 5,
            "data": [
                { "id": format!("{prefix}-1") },
                { "id": format!("{prefix}-2") },
                { "id": format!("{prefix}-3") },
                { "id": format!("{prefix}-4") },
                { "id": format!("{prefix}-5") }
            ]
        })
    };
    let five_jobs = json!({
        "activities": [
            { "execution": { "workflowId": "j1", "runId": "j1" }, "status": "ACTIVITY_TASK_STATE_COMPLETED", "startTime": "2026-12-20T01:00:00Z" },
            { "execution": { "workflowId": "j2", "runId": "j2" }, "status": "ACTIVITY_TASK_STATE_COMPLETED", "startTime": "2026-12-20T02:00:00Z" },
            { "execution": { "workflowId": "j3", "runId": "j3" }, "status": "ACTIVITY_TASK_STATE_COMPLETED", "startTime": "2026-12-20T03:00:00Z" },
            { "execution": { "workflowId": "j4", "runId": "j4" }, "status": "ACTIVITY_TASK_STATE_COMPLETED", "startTime": "2026-12-20T04:00:00Z" },
            { "execution": { "workflowId": "j5", "runId": "j5" }, "status": "ACTIVITY_TASK_STATE_COMPLETED", "startTime": "2026-12-20T05:00:00Z" }
        ]
    });

    let (base, served) = serve_json(vec![
        (200, five_rows("st")),
        (200, five_rows("run")),
        (200, five_rows("ev")),
        (200, five_jobs),
    ])
    .await;

    let tool = tool_for(&base, "sk-limit");

    let studies = tool
        .execute(json!({ "action": "studies", "limit": 2 }))
        .await
        .unwrap();
    assert_eq!(studies.content["ok"], true);
    assert_eq!(studies.content["data"]["data"].as_array().unwrap().len(), 2);

    let runs = tool
        .execute(json!({ "action": "runs", "limit": 2 }))
        .await
        .unwrap();
    assert_eq!(runs.content["ok"], true);
    assert_eq!(runs.content["data"]["data"].as_array().unwrap().len(), 2);

    let ledger = tool
        .execute(json!({ "action": "ledger", "limit": 2 }))
        .await
        .unwrap();
    assert_eq!(ledger.content["ok"], true);
    assert_eq!(ledger.content["data"]["data"].as_array().unwrap().len(), 2);

    let jobs = tool
        .execute(json!({ "action": "jobs", "limit": 2 }))
        .await
        .unwrap();
    assert_eq!(jobs.content["ok"], true);
    assert_eq!(jobs.content["data"]["shown"], 2);
    assert_eq!(jobs.content["data"]["jobs"].as_array().unwrap().len(), 2);

    // Non-positive limit rejected locally without network calls
    for action in ["studies", "runs", "jobs", "ledger"] {
        let bad = tool
            .execute(json!({ "action": action, "limit": 0 }))
            .await
            .unwrap();
        assert_eq!(bad.content["ok"], false, "action={action}");
        assert_eq!(bad.content["error"]["code"], "INVALID_ARGS", "action={action}");
    }

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 4);
    assert!(seen[0].start.contains("/v1/research/studies?limit=2"), "{}", seen[0].start);
    assert!(seen[1].start.contains("/v1/research/runs?limit=2"), "{}", seen[1].start);
    assert!(seen[2].start.contains("/v1/research/evidence?limit=2"), "{}", seen[2].start);
    assert!(
        seen[3].start.contains("/v1/workflow/namespaces/gpu-jobs/activities?")
            && seen[3].start.contains("limit=2"),
        "{}",
        seen[3].start
    );
}

#[tokio::test]
async fn research_singular_and_plural_aliases_work_identically() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        (200, json!({ "total": 1, "data": [{ "id": "st-1" }] })),
        (200, json!({ "total": 1, "data": [{ "id": "run-1" }] })),
        (200, json!({ "workers": [{ "id": "van", "status": "online" }] })),
        (200, json!({ "activities": [{ "execution": { "workflowId": "job-1", "runId": "job-1" }, "status": "ACTIVITY_TASK_STATE_COMPLETED" }] })),
    ])
    .await;

    let tool = tool_for(&base, "sk-alias");

    let st = tool.execute(json!({ "action": "study" })).await.unwrap();
    assert_eq!(st.content["ok"], true);
    assert_eq!(st.content["meta"]["action"], "studies");

    let r = tool.execute(json!({ "action": "run" })).await.unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["meta"]["action"], "runs");

    let m = tool.execute(json!({ "action": "machine" })).await.unwrap();
    assert_eq!(m.content["ok"], true);
    assert_eq!(m.content["meta"]["action"], "machines");

    let j = tool.execute(json!({ "action": "job" })).await.unwrap();
    assert_eq!(j.content["ok"], true);
    assert_eq!(j.content["meta"]["action"], "jobs");

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 4);
    assert_eq!(seen[0].start, "GET /v1/research/studies HTTP/1.1");
    assert_eq!(seen[1].start, "GET /v1/research/runs HTTP/1.1");
    assert_eq!(seen[2].start, "GET /v1/compute/fleet/workers HTTP/1.1");
    assert_eq!(
        seen[3].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities?pageSize=200 HTTP/1.1"
    );
}
