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
    for expected in ["candidates", "compare", "queue"] {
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
        // 3. get: list activities to resolve runId
        (
            200,
            json!({ "activities": [{ "activityId": "job-1", "runId": "run-real-1" }] }),
        ),
        // 4. get: fetch activity by resolved runId
        (
            200,
            json!({ "activityId": "job-1", "runId": "run-real-1", "status": "RUNNING" }),
        ),
        // 5. submit targeted P1 job
        (
            200,
            json!({ "activityId": "job-p1", "runId": "job-p1", "taskQueue": "queue:spark.p1" }),
        ),
        // 6. submit any-GPU P3 job
        (
            200,
            json!({ "activityId": "job-p3", "runId": "job-p3", "taskQueue": "queue:any.p3" }),
        ),
        // 7. cancel: list activities to resolve runId
        (
            200,
            json!({ "activities": [{ "activityId": "job-1", "runId": "run-real-1" }] }),
        ),
        // 8. cancel: POST cancel
        (
            200,
            json!({ "activityId": "job-1", "runId": "run-real-1", "status": "CANCELED" }),
        ),
        // 9. list schedules
        (200, json!({ "schedules": [{ "id": "nightly-eval" }] })),
        // 10. create schedule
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

    // 3+4. get (resolves runId from list)
    let got = tool
        .execute(json!({ "action": "queue", "subaction": "get", "id": "job-1" }))
        .await
        .unwrap();
    assert_eq!(got.content["ok"], true);
    assert_eq!(got.content["data"]["runId"], "run-real-1");

    // 5. submit targeted P1 with full hardware + research metadata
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

    // 6. submit any-GPU P3
    let sub2 = tool
        .execute(json!({
            "action": "queue",
            "subaction": "submit",
            "id": "job-p3",
            "class": "p3",
            "command": "python train.py"
        }))
        .await
        .unwrap();
    assert_eq!(sub2.content["ok"], true);

    // 7+8. cancel (resolves runId cleanly)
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

    // 9. schedules list
    let sched_ls = tool
        .execute(json!({ "action": "queue", "subaction": "schedules" }))
        .await
        .unwrap();
    assert_eq!(sched_ls.content["ok"], true);

    // 10. schedule create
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
    assert_eq!(seen.len(), 10);
    assert_eq!(
        seen[0].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities HTTP/1.1"
    );
    assert_eq!(
        seen[1].start,
        "GET /v1/workflow/namespaces/fleet/activities HTTP/1.1"
    );
    assert_eq!(
        seen[2].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities HTTP/1.1"
    );
    assert_eq!(
        seen[3].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities/job-1/run-real-1 HTTP/1.1"
    );

    assert_eq!(
        seen[4].start,
        "POST /v1/workflow/namespaces/gpu-jobs/activities HTTP/1.1"
    );
    assert_eq!(
        seen[4].headers.get("idempotency-key").map(String::as_str),
        Some("idem-p1")
    );
    assert_eq!(seen[4].body["activityId"], "job-p1");
    assert_eq!(seen[4].body["runId"], "job-p1");
    assert_eq!(seen[4].body["taskQueue"], "queue:spark.p1");
    assert_eq!(seen[4].body["activityType"]["name"], "gpu.run");
    assert_eq!(seen[4].body["startToCloseTimeout"], "3600s");
    assert_eq!(
        seen[4].body["input"]["command"],
        "uv run eval.py --suite gpqa"
    );
    assert_eq!(seen[4].body["input"]["class"], "p1");
    assert_eq!(seen[4].body["input"]["target"], "spark");
    assert_eq!(seen[4].body["input"]["required_backend"], "cuda");
    assert_eq!(seen[4].body["input"]["memory_gb"], 96.0);
    assert_eq!(seen[4].body["input"]["disk_gb"], 200.0);
    assert_eq!(seen[4].body["input"]["max_compute_seconds"], 3600);
    assert_eq!(seen[4].body["input"]["candidate_id"], "cand-42");
    assert_eq!(seen[4].body["input"]["study_id"], "study-7");
    assert_eq!(seen[4].body["input"]["benchmark"], "gpqa");
    assert_eq!(seen[4].body["input"]["sync_cloud"], true);

    assert_eq!(
        seen[5].start,
        "POST /v1/workflow/namespaces/gpu-jobs/activities HTTP/1.1"
    );
    assert_eq!(seen[5].body["taskQueue"], "queue:any.p3");
    assert_eq!(seen[5].body["input"]["command"], "python train.py");

    assert_eq!(
        seen[6].start,
        "GET /v1/workflow/namespaces/gpu-jobs/activities HTTP/1.1"
    );
    assert_eq!(
        seen[7].start,
        "POST /v1/workflow/namespaces/gpu-jobs/activities/job-1/run-real-1/cancel HTTP/1.1"
    );
    assert_eq!(seen[7].body, json!({ "reason": "superseded" }));

    assert_eq!(
        seen[8].start,
        "GET /v1/workflow/namespaces/gpu-jobs/schedules HTTP/1.1"
    );
    assert_eq!(
        seen[9].start,
        "POST /v1/workflow/namespaces/gpu-jobs/schedules HTTP/1.1"
    );
    assert_eq!(seen[9].body["id"], "hourly-bench");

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
