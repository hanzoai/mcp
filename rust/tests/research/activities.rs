use super::*;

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
    assert!(
        ls.content["data"]["data"][0].get("command").is_none(),
        "a summary carries no command"
    );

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
    assert_eq!(seen[1].start, "GET /v1/fleet/workers HTTP/1.1");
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
        (
            json!({ "action": "jobs", "subaction": "enqueue", "command": "echo hi" }),
            "jobs",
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
        (json!({ "action": "jobs", "subaction": "nope" }), "jobs"),
        (json!({ "action": "jobs", "subaction": "ls" }), "jobs"),
        (
            json!({ "action": "jobs", "subaction": "get", "id": "job-1" }),
            "jobs",
        ),
        (json!({ "action": "queue" }), "queue"),
        (json!({ "action": "leaderboard" }), "leaderboard"),
        (
            json!({ "action": "dispatch", "subaction": "cancel", "id": "x" }),
            "dispatch",
        ),
        (
            json!({ "action": "schedule", "subaction": "nope" }),
            "schedule",
        ),
        (
            json!({ "action": "schedule", "subaction": "describe" }),
            "schedule",
        ),
        (
            json!({ "action": "schedule", "subaction": "create" }),
            "schedule",
        ),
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
    for (action, hint) in [
        ("queue", "use `jobs`"),
        ("fleet", "use `machines`"),
        ("get", "use `status`"),
        ("leaderboard", "use `correlate`"),
    ] {
        let res = tool.execute(json!({ "action": action })).await.unwrap();
        let said = res.content["error"]["message"].as_str().unwrap_or_default();
        assert!(!said.contains('\n'), "{said}");
        assert!(said.starts_with(&format!("research: no verb `{action}`; {hint}. Verbs: studies, runs, machines, jobs, schedule")), "{said}");
    }
    let res = tool
        .execute(json!({ "action": "frobnicate" }))
        .await
        .unwrap();
    let said = res.content["error"]["message"].as_str().unwrap_or_default();
    assert!(
        said.starts_with("research: no verb `frobnicate`. Verbs: studies"),
        "{said}"
    );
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
    let res = tool.execute(json!({ "action": "jobs" })).await.unwrap();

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
    assert_eq!(
        res.content["ok"], true,
        "correlate envelope: {}",
        res.content
    );
    assert_eq!(
        res.content["data"]["groups"][0]["agent_model"],
        "antigravity"
    );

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
    assert_eq!(
        res.content["ok"], true,
        "jobs submit envelope: {}",
        res.content
    );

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
        run0["id"]
            .as_str()
            .is_some_and(|s| s.starts_with("swe_bench_verified-gpt6.3-astra-")),
        "expected auto-generated run id, got {:?}",
        run0["id"]
    );

    // Verify GET /v1/research/runs query string.
    assert!(
        seen[1].start.contains("agent_model=fable-5.2"),
        "got {}",
        seen[1].start
    );
    assert!(
        seen[1].start.contains("agent_harness=claude-code"),
        "got {}",
        seen[1].start
    );
    assert!(
        seen[1].start.contains("experiment_group=arena-2026-q4"),
        "got {}",
        seen[1].start
    );

    // Verify GET /v1/research/correlate query string.
    assert!(
        seen[2].start.starts_with("GET /v1/research/correlate?"),
        "got {}",
        seen[2].start
    );
    assert!(
        seen[2].start.contains("experiment_group=arena-2026-q4"),
        "got {}",
        seen[2].start
    );
    assert!(
        seen[2].start.contains("baseline_model=zen7"),
        "got {}",
        seen[2].start
    );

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
