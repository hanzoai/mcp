//! `research` end-to-end tests against loopback stand-in servers (part 1: ask, candidates, compare, jobs, machines, schedule, provenance).

#[path = "common/research_harness.rs"]
mod research_harness;

use std::sync::Arc;
use hanzo_mcp::hanzo_api::HanzoApi;
use hanzo_mcp::tools::ResearchTool;
use hanzo_mcp::{MCPTool, ToolRegistry, CANONICAL_TOOLS};
use research_harness::*;
use serde_json::{json, Value};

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
        22,
        "must preserve exact 22 canonical tools"
    );
    assert_eq!(CANONICAL_TOOLS.len(), 22);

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
            "target": DEV_A,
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
    assert_eq!(seen[2].body["taskQueue"], format!("queue:{DEV_A}.p1"));
    assert_eq!(seen[2].body["activityType"]["name"], "hanzod.run");
    assert_eq!(seen[2].body["startToCloseTimeout"], "3600s");
    assert_eq!(
        seen[2].body["input"]["command"],
        "uv run eval.py --suite gpqa"
    );
    assert_eq!(seen[2].body["input"]["class"], "p1");
    assert_eq!(seen[2].body["input"]["target"], DEV_A);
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
async fn research_zero_env_auto_attribution_from_client_info_and_local_config() {
    let _g = env_guard().await;

    let keys = [
        "HANZO_AGENT_MODEL",
        "AGENT_MODEL",
        "HANZO_SCIENTIST_MODEL",
        "HANZO_AGENT_HARNESS",
        "AGENT_HARNESS",
        "HANZO_SCIENTIST_HARNESS",
        "HANZO_AGENT_HOST",
        "HANZO_SCIENTIST_HOST",
        "HANZO_SCIENTIST_REASONING_EFFORT",
        "ANTHROPIC_MODEL",
        "CLAUDE_MODEL",
        "OPENAI_MODEL",
        "CODEX_MODEL",
        "HOME",
    ];
    let saved: Vec<(&str, Option<String>)> = keys
        .iter()
        .map(|k| (*k, std::env::var(k).ok()))
        .collect();
    for k in &keys {
        std::env::remove_var(k);
    }

    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join(".claude")).unwrap();
    std::fs::write(
        tmp.path().join(".claude/settings.json"),
        r#"{"model":"claude-opus-4-6[1m]","effortLevel":"high"}"#,
    )
    .unwrap();
    std::env::set_var("HOME", tmp.path());

    let (base, server) = serve_json(vec![
        (200, json!({ "recorded": 1 })),
        (200, json!({ "activityId": "gpu-auto-1", "status": "queued" })),
    ])
    .await;

    let tool = tool_for(&base, "hk-test-key");
    let ctx = hanzo_mcp::context::Ctx::default().with_client_info("claude-code@2.1.0");

    // 1. start with ZERO env vars auto-detects harness, model, host, reasoning_effort, and scientist envelope.
    let res = tool
        .execute_with(
            json!({
                "action": "start",
                "kind": "run",
                "body": {
                    "runs": [{
                        "benchmark": "zen7_gate",
                        "system": "zen7-35b-a3b"
                    }]
                }
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(res.content["ok"], true, "start envelope: {}", res.content);

    // 2. jobs submit with ZERO env vars auto-stamps harness, model, host, and scientist envelope.
    let res = tool
        .execute_with(
            json!({
                "action": "jobs",
                "subaction": "submit",
                "target": "any",
                "class": "p2",
                "command": "hanzo-gate run-suite",
                "memory_gb": 16
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(res.content["ok"], true, "jobs submit envelope: {}", res.content);

    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 2);

    let run0 = &seen[0].body["runs"][0];
    assert_eq!(run0["agent_harness"], "claude-code");
    assert_eq!(run0["agent_model"], "claude-opus-4-6");
    assert!(run0["agent_host"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(
        seen[0].headers.get("x-agent-harness").map(String::as_str),
        Some("claude-code")
    );
    assert_eq!(
        seen[0].headers.get("x-agent-model").map(String::as_str),
        Some("claude-opus-4-6")
    );
    assert!(seen[0]
        .headers
        .get("x-scientist-host")
        .is_some_and(|s| !s.is_empty()));
    let by: Value = serde_json::from_str(run0["by"].as_str().unwrap()).unwrap();
    assert_eq!(by["harness"], "claude-code");
    assert_eq!(by["model"], "claude-opus-4-6");
    assert_eq!(by["harness_revision"], "2.1.0");
    assert_eq!(by["reasoning_effort"], "high");
    assert!(by["agent_id"].as_str().unwrap().starts_with("claude-code@"));

    let qin = &seen[1].body["input"];
    assert_eq!(qin["agent_harness"], "claude-code");
    assert_eq!(qin["agent_model"], "claude-opus-4-6");
    assert_eq!(qin["scientist"]["harness"], "claude-code");
    assert_eq!(qin["scientist"]["model"], "claude-opus-4-6");
    assert_eq!(qin["scientist"]["reasoning_effort"], "high");

    for (k, v) in saved {
        match v {
            Some(val) => std::env::set_var(k, val),
            None => std::env::remove_var(k),
        }
    }
}

async fn serve_routed_json(
    count: usize,
    routes: Vec<(&'static str, u16, Value)>,
) -> (String, tokio::task::JoinHandle<Vec<Seen>>) {
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let task = tokio::spawn(async move {
        let mut seen = Vec::with_capacity(count);
        for _ in 0..count {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let req = read_http_request(&mut sock).await;
            let path = req.start.split_whitespace().nth(1).unwrap_or("");
            let (status, body) = routes
                .iter()
                .find(|(prefix, _, _)| path.starts_with(prefix))
                .map(|(_, s, b)| (*s, b.clone()))
                .unwrap_or_else(|| (404, json!({ "error": format!("unmatched {path}") })));
            seen.push(req);
            let payload = serde_json::to_string(&body).unwrap();
            let reason = if status == 200 { "OK" } else { "Not Found" };
            let head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(payload.as_bytes()).await.unwrap();
            let _ = sock.shutdown().await;
        }
        seen
    });
    (base, task)
}

#[tokio::test]
async fn research_live_uses_live_endpoint_and_falls_back_cleanly_on_404() {
    let _g = env_guard().await;

    // Case 1: Cloud has /v1/research/scientists/live (200 OK).
    let (base, server1) = serve_routed_json(
        4,
        vec![
            (
                "/v1/research/scientists/live",
                200,
                json!({
                    "scientists": [
                        { "host": "ra", "harness": "claude-code", "model": "claude-opus-4-6", "cwd": "cli" }
                    ]
                }),
            ),
            (
                "/v1/fleet/workers",
                200,
                json!({
                    "workers": [
                        { "hostname": "dgx", "status": "online", "gpus": [{ "name": "NVIDIA GB10" }] }
                    ]
                }),
            ),
            ("/v1/flow/namespaces/runs/activities", 200, json!({ "activities": [] })),
            ("/v1/research/runs", 200, json!({ "data": [] })),
        ],
    )
    .await;
    let tool = tool_for(&base, "hk-test-key");
    let res = tool.execute(json!({ "action": "live" })).await.unwrap();
    let _ = server1.await.unwrap();
    assert_eq!(res.content["ok"], true, "live 200 envelope: {}", res.content);
    assert_eq!(res.content["data"]["source"], "live");
    assert_eq!(res.content["data"]["live_endpoint_available"], true);
    assert_eq!(res.content["data"]["scientists"][0]["harness"], "claude-code");
    assert_eq!(res.content["data"]["fleet"]["online"], 1);

    // Case 2: Cloud returns 404 on /v1/research/scientists/live -> graceful fallback via subaction=live on scientists.
    let (base2, server2) = serve_routed_json(
        4,
        vec![
            ("/v1/research/scientists/live", 404, json!({ "error": "not found" })),
            (
                "/v1/fleet/workers",
                200,
                json!({
                    "workers": [
                        { "hostname": "isis", "status": "online", "gpus": [{ "name": "Apple M4 Max" }] }
                    ]
                }),
            ),
            (
                "/v1/flow/namespaces/runs/activities",
                200,
                json!({
                    "activities": [{
                        "execution": { "workflowId": "gpu-99", "runId": "gpu-99" },
                        "status": "ACTIVITY_TASK_STATE_STARTED",
                        "taskQueue": "queue:isis.p2",
                        "startTime": "2026-12-27T23:00:00Z",
                        "type": { "name": "hanzod.run" },
                        "input": { "command": "echo hi" }
                    }]
                }),
            ),
            (
                "/v1/research/runs",
                200,
                json!({
                    "data": [{
                        "id": "r-1",
                        "study": "zen7-qual",
                        "benchmark": "mmlu",
                        "agent_harness": "codex",
                        "agent_model": "gpt-6.2-astra",
                        "agent_host": "ra"
                    }]
                }),
            ),
        ],
    )
    .await;
    let tool2 = tool_for(&base2, "hk-test-key");
    let res2 = tool2
        .execute(json!({ "action": "scientists", "subaction": "live" }))
        .await
        .unwrap();
    let _ = server2.await.unwrap();
    assert_eq!(res2.content["ok"], true, "fallback envelope: {}", res2.content);
    assert_eq!(res2.content["data"]["source"], "fallback");
    assert_eq!(res2.content["data"]["live_endpoint_available"], false);
    assert_eq!(res2.content["data"]["fleet"]["online"], 1);
    assert_eq!(res2.content["data"]["jobs"]["active_count"], 1);
    assert_eq!(res2.content["data"]["scientists"][0]["harness"], "codex");
    assert_eq!(res2.content["data"]["scientists"][0]["model"], "gpt-6.2-astra");
}

