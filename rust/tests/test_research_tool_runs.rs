//! `research` end-to-end tests against loopback stand-in servers (part 2: dispatch, cancel, credential rotation, status, limit, machine resolution).

#[path = "common/research_harness.rs"]
mod research_harness;

use std::sync::Arc;
use hanzo_mcp::hanzo_api::HanzoApi;
use hanzo_mcp::tools::ResearchTool;
use hanzo_mcp::MCPTool;
use research_harness::*;
use serde_json::{json, Value};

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

fn devices() -> Value {
    json!({ "devices": [
        { "name": "alpha", "id": DEV_A, "state": "online" },
        { "name": "Beta", "id": DEV_B, "state": "online" },
    ] })
}

fn submit(target: Option<&str>) -> Value {
    let mut args = json!({ "action": "jobs", "subaction": "submit", "command": "echo hi", "memory_gb": 8 });
    if let Some(t) = target {
        args["target"] = json!(t);
    }
    args
}

#[tokio::test]
async fn submit_passes_ids_and_any_through_without_asking_the_devices_api() {
    let _g = env_guard().await;
    for target in [Some(DEV_A), Some(SRC_C), Some("any"), None] {
        let (base, served) = serve_json(vec![(200, json!({ "activityId": "j" }))]).await;
        let r = tool_for(&base, "sk-test").execute(submit(target)).await.unwrap();
        assert_eq!(r.content["ok"], true, "{}", r.content);
        let seen = served.await.expect("server");
        assert_eq!(seen.len(), 1, "no devices lookup for {target:?}");
        assert_eq!(seen[0].start, "POST /v1/flow/namespaces/runs/activities HTTP/1.1");
        let want = format!("queue:{}.p2", target.unwrap_or("any"));
        assert_eq!(seen[0].body["taskQueue"], want);
    }
}

#[tokio::test]
async fn submit_resolves_a_name_and_name_dot_local_to_the_device_id() {
    let _g = env_guard().await;
    for target in ["alpha", "ALPHA.local"] {
        let (base, served) = serve_json(vec![(200, devices()), (200, json!({ "activityId": "j" }))]).await;
        let r = tool_for(&base, "sk-test").execute(submit(Some(target))).await.unwrap();
        assert_eq!(r.content["ok"], true, "{}", r.content);
        let seen = served.await.expect("server");
        assert_eq!(seen[0].start, "GET /v1/devices HTTP/1.1");
        assert_eq!(seen[1].body["taskQueue"], format!("queue:{DEV_A}.p2"));
        assert_eq!(seen[1].body["input"]["target"], DEV_A);
    }
}

#[tokio::test]
async fn submit_refuses_an_unknown_name_listing_known_ones_and_never_posts() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![(200, devices())]).await;
    let r = tool_for(&base, "sk-test").execute(submit(Some("gamma"))).await.unwrap();
    assert_eq!(r.content["ok"], false);
    assert_eq!(r.content["error"]["code"], "INVALID_ARGS");
    assert!(r.content["error"]["message"].as_str().unwrap().contains("known machines: alpha, Beta"), "{}", r.content);
    assert_eq!(served.await.expect("server").len(), 1);
}

#[tokio::test]
async fn submit_refuses_an_ambiguous_name_listing_candidate_ids_and_never_posts() {
    let _g = env_guard().await;
    let mut d = devices();
    d["devices"].as_array_mut().unwrap().push(json!({ "name": "alpha.local", "id": SRC_C }));
    let (base, served) = serve_json(vec![(200, d)]).await;
    let r = tool_for(&base, "sk-test").execute(submit(Some("alpha"))).await.unwrap();
    assert_eq!(r.content["ok"], false);
    assert!(r.content["error"]["message"].as_str().unwrap().contains(&format!("{DEV_A}, {SRC_C}")), "{}", r.content);
    assert_eq!(served.await.expect("server").len(), 1);
}

#[tokio::test]
async fn jobs_list_resolves_a_name_to_the_id_the_queue_carries() {
    let _g = env_guard().await;
    let job = |id: &str, queue: &str| {
        json!({ "execution": { "workflowId": id, "runId": id }, "status": "ACTIVITY_TASK_STATE_STARTED", "taskQueue": queue })
    };
    let (base, _served) = serve_json(vec![
        (200, devices()),
        (200, json!({ "activities": [job("on-a", &format!("queue:{DEV_A}.p1")), job("on-b", &format!("queue:{DEV_B}.p1"))] })),
    ])
    .await;
    let r = tool_for(&base, "sk-test")
        .execute(json!({ "action": "jobs", "subaction": "list", "target": "alpha" }))
        .await
        .unwrap();
    let ids: Vec<&str> = r.content["data"]["data"].as_array().unwrap().iter().map(|j| j["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["on-a"]);
}

#[tokio::test]
async fn schedule_create_resolves_the_machine_in_task_queue() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![(200, devices()), (200, json!({}))]).await;
    let body = json!({ "id": "s", "cron": "0 * * * *", "taskQueue": "queue:beta.local.p3" });
    let r = tool_for(&base, "sk-test")
        .execute(json!({ "action": "schedule", "subaction": "create", "body": body }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true, "{}", r.content);
    let seen = served.await.expect("server");
    assert_eq!(seen[1].body["taskQueue"], format!("queue:{DEV_B}.p3"));

    let (base, served) = serve_json(vec![(200, devices())]).await;
    let bad = json!({ "id": "s", "taskQueue": "queue:gamma.p3" });
    let r = tool_for(&base, "sk-test")
        .execute(json!({ "action": "schedule", "subaction": "create", "body": bad }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], false);
    assert_eq!(served.await.expect("server").len(), 1);
}
