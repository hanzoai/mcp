//! `science` and `research` end-to-end tests against loopback stand-in servers.

#[path = "common/science_harness.rs"]
mod science_harness;

use hanzo_mcp::hanzo_api::HanzoApi;
use hanzo_mcp::tools::ScienceTool;
use hanzo_mcp::{MCPTool, ToolRegistry, CANONICAL_TOOLS};
use science_harness::*;
use serde_json::json;
use std::sync::Arc;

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
        .execute("research", json!({ "query": "is simple easy" }))
        .await
        .expect("research executes");

    assert_eq!(out.content["ok"], true, "envelope: {}", out.content);
    let data = &out.content["data"];
    assert_eq!(data["answer"], "Simple is not easy");
    assert_eq!(data["query"], "is simple easy");
    assert_eq!(data["complete"], true);
    assert_eq!(data["follow_ups"], json!(["Why?"]));
    assert_eq!(
        data["sources"],
        json!([{ "url": "https://clojure.org/about", "title": "Clojure", "favicon": "https://f/c" }])
    );
    assert_eq!(out.content["meta"]["tool"], "research");

    let seen = served.await.expect("server");
    assert_eq!(seen.start, "POST /v1/search/ask HTTP/1.1");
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
async fn science_and_research_are_advertised() {
    let registry = ToolRegistry::with_defaults();
    let advertised = registry.get_definitions();
    assert_eq!(advertised.len(), 25);
    assert_eq!(CANONICAL_TOOLS.len(), 25);
    let def = |name: &str| {
        advertised
            .iter()
            .find(|d| d["name"] == name)
            .unwrap_or_else(|| panic!("{name} is advertised"))
            .clone()
    };

    assert_eq!(
        def("science")["inputSchema"]["properties"]["action"]["enum"],
        json!([
            "run",
            "record",
            "start",
            "runs",
            "status",
            "cancel",
            "machines",
            "live",
            "scientists",
            "studies",
            "hypotheses",
            "ledger",
            "evidence",
            "artifacts",
            "candidates",
            "compare",
            "correlate",
            "evaluations",
            "lineage",
            "replicate",
            "release_status"
        ])
    );
    let said = def("science").to_string();
    for gone in [
        "/v1/flow",
        "/v1/flows/engine",
        "gpu-jobs",
        "namespace",
        "queue",
        "dispatch",
    ] {
        assert!(!said.contains(gone), "{gone} in {said}");
    }
    let research = def("research");
    let properties = research["inputSchema"]["properties"].as_object().unwrap();
    assert_eq!(properties.keys().collect::<Vec<_>>(), ["query"]);
}

#[tokio::test]
async fn research_takes_a_question_only_and_says_where_an_action_went() {
    let _g = env_guard().await;
    std::env::set_var("HANZO_API_BASE", "http://127.0.0.1:1");
    std::env::set_var("HANZO_API_KEY", "sk-test");
    let registry = ToolRegistry::with_defaults();
    for (action, hint) in [
        ("jobs", "use `runs`"),
        ("dispatch", "use `run`"),
        ("runs", "`science` tool"),
        ("search", "drop `action`"),
    ] {
        let out = registry
            .execute("research", json!({ "action": action }))
            .await
            .unwrap();
        let said = out.content["error"]["message"].as_str().unwrap_or_default();
        assert!(
            said.contains(hint) && !said.contains('\n'),
            "{action}: {said}"
        );
    }
}

#[tokio::test]
async fn science_run_posts_one_dispatched_run() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        (201, json!({ "run_id": "r-1" })),
        (201, json!({ "run_id": "r-2" })),
    ])
    .await;
    let tool = tool_for(&base, "sk-run");

    let build = tool
        .execute(json!({
            "action": "run", "kind": "build", "command": "make build", "target": "gpu-0",
            "repo": "hanzoai/mcp", "ref": "feat/science", "idempotency_key": "idem-1"
        }))
        .await
        .unwrap();
    assert_eq!(build.content["ok"], true, "{}", build.content);
    assert_eq!(build.content["data"]["run_id"], "r-1");

    let bench = tool
        .execute(json!({
            "action": "run", "kind": "bench", "command": "gen bench", "required_backend": "CUDA",
            "memory_gb": 96, "timeout_seconds": 3600, "artifact_paths": ["out/result.json"],
            "study_id": "st-1", "benchmark": "gpqa", "candidate_id": "cand-1",
            "body": { "expected_questions": 198, "dispatch": false }
        }))
        .await
        .unwrap();
    assert_eq!(bench.content["ok"], true, "{}", bench.content);

    let seen = served.await.expect("server");
    assert_eq!(seen[0].start, "POST /v1/science/runs HTTP/1.1");
    assert_eq!(
        seen[0].headers.get("idempotency-key").map(String::as_str),
        Some("idem-1")
    );
    let first = &seen[0].body;
    assert_eq!(first["dispatch"], true);
    assert_eq!(first["kind"], "build");
    assert_eq!(first["command"], "make build");
    assert_eq!(first["target"], "gpu-0", "cloud resolves the name");
    assert_eq!(first["ref"], "feat/science");
    let second = &seen[1].body;
    assert_eq!(second["dispatch"], true, "a body cannot turn dispatch off");
    assert_eq!(second["benchmark_id"], "gpqa");
    assert_eq!(second["study_id"], "st-1");
    assert_eq!(second["memory_gb"], 96);
    assert_eq!(second["timeout_seconds"], 3600);
    assert_eq!(second["artifact_paths"], json!(["out/result.json"]));
    assert_eq!(second["expected_questions"], 198);
}

#[tokio::test]
async fn science_runs_status_cancel_and_machines() {
    let _g = env_guard().await;
    let waiting =
        json!({ "run_id": "r-1", "state": "queued", "waiting": "reserved by ada until 18:00" });
    let (base, served) = serve_json(vec![
        (200, json!({ "runs": [waiting, { "run_id": "r-2" }] })),
        (200, waiting.clone()),
        (200, json!({ "run_id": "r-1", "state": "canceled" })),
        (
            200,
            json!({ "machines": [{ "name": "gpu-0" }, { "name": "gpu-1" }] }),
        ),
    ])
    .await;
    let tool = tool_for(&base, "sk-runs");

    let runs = tool
        .execute(json!({ "kind": "test", "limit": 1 }))
        .await
        .unwrap()
        .content;
    assert_eq!(runs["meta"]["action"], "runs", "runs is the default");
    assert_eq!(runs["data"]["runs"], json!([waiting]));
    let status = tool
        .execute(json!({ "action": "status", "id": "r-1" }))
        .await
        .unwrap()
        .content;
    assert_eq!(status["data"]["waiting"], "reserved by ada until 18:00");
    let cancel = tool
        .execute(json!({ "action": "cancel", "id": "r-1", "reason": "superseded" }))
        .await
        .unwrap()
        .content;
    assert_eq!(cancel["ok"], true, "{cancel}");
    let machines = tool
        .execute(json!({ "action": "machines" }))
        .await
        .unwrap()
        .content;
    assert_eq!(machines["data"]["count"], 2);

    let seen = served.await.expect("server");
    let starts: Vec<&str> = seen.iter().map(|s| s.start.as_str()).collect();
    assert_eq!(
        starts,
        [
            "GET /v1/science/runs?kind=test&limit=1 HTTP/1.1",
            "GET /v1/science/runs/r-1 HTTP/1.1",
            "POST /v1/science/runs/r-1/cancel HTTP/1.1",
            "GET /v1/science/machines HTTP/1.1",
        ]
    );
    assert_eq!(seen[2].body, json!({ "reason": "superseded" }));
}

#[tokio::test]
async fn science_studies_hypotheses_ledger_and_correlate() {
    let _g = env_guard().await;
    let (base, served) = serve_json((0..6).map(|_| (200, json!({}))).collect()).await;
    let tool = tool_for(&base, "sk-reg");
    for args in [
        json!({ "action": "studies", "id": "st-1" }),
        json!({ "action": "studies", "body": { "id": "st-1", "title": "t", "question": "q" } }),
        json!({ "action": "hypotheses" }),
        json!({ "action": "hypotheses", "body": { "statement": "a", "null_hypothesis": "b" } }),
        json!({ "action": "ledger", "body": { "id": "ev-1" } }),
        json!({ "action": "correlate", "benchmark": "gpqa", "baseline_model": "zen7" }),
    ] {
        let out = tool.execute(args).await.unwrap().content;
        assert_eq!(out["ok"], true, "{out}");
    }
    let seen = served.await.expect("server");
    let starts: Vec<&str> = seen.iter().map(|s| s.start.as_str()).collect();
    assert_eq!(
        starts,
        [
            "GET /v1/science/studies?id=st-1 HTTP/1.1",
            "POST /v1/science/studies HTTP/1.1",
            "GET /v1/science/hypotheses HTTP/1.1",
            "POST /v1/science/hypotheses HTTP/1.1",
            "POST /v1/science/evidence HTTP/1.1",
            "GET /v1/science/correlate?benchmark=gpqa&baseline_model=zen7 HTTP/1.1",
        ]
    );
}

#[tokio::test]
async fn science_record_and_start_file_without_dispatching() {
    let _g = env_guard().await;
    let (base, served) = serve_json((0..2).map(|_| (201, json!({}))).collect()).await;
    let tool = tool_for(&base, "sk-record");
    for args in [
        json!({
            "action": "record", "kind": "eval", "study_id": "st-1", "benchmark": "gpqa",
            "completion": "complete", "body": { "answered": 198, "dispatch": true }
        }),
        json!({ "action": "start", "body": { "id": "exp-1", "subject": "zen" } }),
    ] {
        let out = tool.execute(args).await.unwrap().content;
        assert_eq!(out["ok"], true, "{out}");
    }
    let seen = served.await.expect("server");
    assert_eq!(seen[0].start, "POST /v1/science/runs HTTP/1.1");
    assert_eq!(seen[0].body.get("dispatch"), None);
    assert_eq!(seen[0].body["study_id"], "st-1");
    assert_eq!(seen[0].body["benchmark_id"], "gpqa");
    assert_eq!(seen[0].body["completion"], "complete");
    assert_eq!(seen[0].body["answered"], 198);
    assert_eq!(seen[1].start, "POST /v1/science/experiments HTTP/1.1");
    assert_eq!(seen[1].body["experiments"][0]["id"], "exp-1");
    assert_eq!(seen[1].body["attempts"], json!([]));
}

#[tokio::test]
async fn science_evidence_evaluations_lineage_claims_and_release_status() {
    let _g = env_guard().await;
    let (base, served) = serve_json((0..9).map(|_| (200, json!({}))).collect()).await;
    let tool = tool_for(&base, "sk-research");
    for args in [
        json!({ "action": "evidence", "id": "ev-1" }),
        json!({ "action": "evidence", "body": { "id": "ev-2" } }),
        json!({ "action": "evaluations", "benchmark": "gpqa" }),
        json!({ "action": "lineage", "id": "ev-1" }),
        json!({ "action": "lineage", "kind": "experiment", "id": "exp-1" }),
        json!({ "action": "replicate" }),
        json!({ "action": "replicate", "id": "cl-1" }),
        json!({ "action": "release_status" }),
        json!({ "action": "release_status", "kind": "standard" }),
    ] {
        let out = tool.execute(args).await.unwrap().content;
        assert_eq!(out["ok"], true, "{out}");
    }
    let seen = served.await.expect("server");
    let starts: Vec<&str> = seen.iter().map(|s| s.start.as_str()).collect();
    assert_eq!(
        starts,
        [
            "GET /v1/science/evidence/ev-1 HTTP/1.1",
            "POST /v1/science/evidence HTTP/1.1",
            "GET /v1/science/evaluations?benchmark=gpqa HTTP/1.1",
            "GET /v1/science/evidence/ev-1/dependents HTTP/1.1",
            "GET /v1/science/experiments/exp-1/versions HTTP/1.1",
            "GET /v1/science/claims HTTP/1.1",
            "POST /v1/science/claims/cl-1/replicate HTTP/1.1",
            "GET /v1/science/decisions HTTP/1.1",
            "GET /v1/science/standard HTTP/1.1",
        ]
    );
}

#[tokio::test]
async fn science_scientists_groups_by_declaration_and_live_infers_from_runs() {
    let _g = env_guard().await;
    let by = json!({
        "schema": "scientist/v1", "agent_id": "a", "model": "m", "model_revision": "1",
        "harness": "h", "harness_revision": "2", "mcp_version": "3", "protocol": "p", "trial": "t"
    })
    .to_string();
    let row = |id: &str, by: &str| json!({ "id": id, "study": "s", "benchmark": "b", "by": by });
    let page = json!({ "total": 2, "data": [row("r-1", &by), row("r-2", "")] });
    let (base, served) = serve_json(vec![(200, page)]).await;
    let tool = tool_for(&base, "sk-who");
    let out = tool
        .execute(json!({ "action": "scientists", "study_id": "s", "benchmark": "b" }))
        .await
        .unwrap()
        .content;
    assert_eq!(out["data"]["groups"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(out["data"]["unattributed_run_ids"], json!(["r-2"]));
    assert_eq!(
        served.await.expect("server")[0].start,
        "GET /v1/science/runs?benchmark=b HTTP/1.1"
    );

    // The three reads race, so the stand-in answers each with the same body.
    let both = json!({
        "scientists": [{ "host": "gpu-0" }],
        "machines": [{ "name": "gpu-0", "online": true }, { "name": "gpu-1", "online": false }],
        "runs": [{ "run_id": "r-1" }]
    });
    let (base, served) = serve_json((0..3).map(|_| (200, both.clone())).collect()).await;
    let out = tool_for(&base, "sk-who")
        .execute(json!({ "action": "live" }))
        .await
        .unwrap()
        .content;
    assert_eq!(out["data"]["source"], "live", "{out}");
    assert_eq!(out["data"]["machines"]["online"], 1);
    assert_eq!(out["data"]["runs"], json!([{ "run_id": "r-1" }]));
    let mut starts: Vec<String> = served
        .await
        .expect("server")
        .into_iter()
        .map(|s| s.start)
        .collect();
    starts.sort();
    assert_eq!(
        starts,
        [
            "GET /v1/science/scientists/live HTTP/1.1",
            "GET /v1/science/machines HTTP/1.1",
            "GET /v1/science/runs HTTP/1.1",
        ]
    );
}

#[tokio::test]
async fn science_refuses_bad_arguments_without_a_request() {
    let _g = env_guard().await;
    let tool = tool_for("http://127.0.0.1:1", "sk-validate");
    for args in [
        json!({ "action": "run", "command": "make" }),
        json!({ "action": "run", "kind": "deploy", "command": "make" }),
        json!({ "action": "run", "kind": "build" }),
        json!({ "action": "run", "kind": "build", "command": "make", "memory_gb": 1.5 }),
        json!({ "action": "run", "kind": "build", "command": "make", "timeout_seconds": 0 }),
        json!({ "action": "status" }),
        json!({ "action": "cancel", "id": ".." }),
        json!({ "action": "cancel", "id": "a/b" }),
        json!({ "action": "compare", "baseline": "only-one" }),
        json!({ "action": "candidates", "subaction": "create" }),
        json!({ "action": "runs", "limit": 0 }),
        json!({ "action": "start", "kind": "run", "body": { "id": "x" } }),
        json!({ "action": "start", "body": {} }),
        json!({ "action": "lineage" }),
        json!({ "action": "lineage", "id": ".." }),
        json!({ "action": "scientists" }),
    ] {
        let out = tool.execute(args.clone()).await.unwrap().content;
        assert_eq!(out["error"]["code"], "INVALID_ARGS", "{args}: {out}");
    }
}

#[tokio::test]
async fn science_answers_an_old_name_with_the_new_one_in_one_line() {
    let _g = env_guard().await;
    let tool = tool_for("http://127.0.0.1:1", "sk-verbs");
    for (old, new) in [
        ("jobs", "use `runs`"),
        ("dispatch", "use `run`"),
        ("schedule", "use `run`"),
        ("search", "use the `research` tool"),
        ("who", "use `live`"),
        ("fleet", "use `machines`"),
    ] {
        let out = tool
            .execute(json!({ "action": old }))
            .await
            .unwrap()
            .content;
        let said = out["error"]["message"].as_str().unwrap_or_default();
        assert!(
            said.starts_with(&format!("science: no verb `{old}`; {new}")),
            "{said}"
        );
        assert!(!said.contains('\n'), "{said}");
    }
}

#[tokio::test]
async fn science_rereads_the_credential_file_and_fails_closed_without_it() {
    let _g = env_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let cred = dir.path().join("run-credential");
    std::fs::write(&cred, "tok-1\n").unwrap();
    let (base, served) = serve_json(vec![(200, json!({})), (200, json!({}))]).await;
    std::env::set_var("HANZO_API_BASE", &base);
    std::env::set_var("HANZO_API_KEY", "sk-stale-env-never-used");
    std::env::set_var("HANZO_API_KEY_FILE", &cred);
    let tool = ScienceTool::with_api(HanzoApi::from_env());

    let runs = || tool.execute(json!({ "action": "runs" }));
    assert_eq!(runs().await.unwrap().content["ok"], true);
    std::fs::write(&cred, "tok-2\n").unwrap();
    assert_eq!(runs().await.unwrap().content["ok"], true);
    std::fs::remove_file(&cred).unwrap();
    assert_eq!(runs().await.unwrap().content["error"]["code"], "NO_API_KEY");
    std::env::remove_var("HANZO_API_KEY_FILE");

    let seen = served.await.expect("server");
    let bearers: Vec<_> = seen
        .iter()
        .filter_map(|s| s.headers.get("authorization"))
        .collect();
    assert_eq!(bearers, ["Bearer tok-1", "Bearer tok-2"]);
}

#[tokio::test]
async fn science_run_attributes_itself_from_client_info_and_local_config() {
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
        "ANTHROPIC_MODEL",
        "CLAUDE_MODEL",
        "HANZO_EXPERIMENT_GROUP",
        "HOME",
    ];
    let saved: Vec<(&str, Option<String>)> =
        keys.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    for k in &keys {
        std::env::remove_var(k);
    }
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join(".claude")).unwrap();
    std::fs::write(
        tmp.path().join(".claude/settings.json"),
        r#"{"model":"claude-opus-4-6[1m]"}"#,
    )
    .unwrap();
    std::env::set_var("HOME", tmp.path());

    let (base, served) = serve_json(vec![(201, json!({ "run_id": "r-1" }))]).await;
    let tool = tool_for(&base, "hk-test-key");
    let ctx = hanzo_mcp::context::Ctx::default().with_client_info("claude-code@2.1.0");
    let out = tool
        .execute_with(
            json!({ "action": "run", "kind": "test", "command": "make test" }),
            &ctx,
        )
        .await
        .unwrap();
    for (k, v) in saved {
        match v {
            Some(val) => std::env::set_var(k, val),
            None => std::env::remove_var(k),
        }
    }
    assert_eq!(out.content["ok"], true, "{}", out.content);

    let seen = served.await.expect("server");
    assert_eq!(seen[0].body["agent_harness"], "claude-code");
    assert_eq!(seen[0].body["agent_model"], "claude-opus-4-6");
    assert_eq!(seen[0].body["mcp_client"], "claude-code@2.1.0");
    assert_eq!(
        seen[0].headers.get("x-agent-harness").map(String::as_str),
        Some("claude-code")
    );
}

#[tokio::test]
async fn science_candidates_lifecycle_list_frontier_create_qualify_retract() {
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
        "GET /v1/science/candidates?project=zoo&family=zen HTTP/1.1"
    );
    assert_eq!(
        seen[1].start,
        "GET /v1/science/candidates/frontier?project=zoo&family=zen HTTP/1.1"
    );
    assert_eq!(seen[2].start, "POST /v1/science/candidates HTTP/1.1");
    assert_eq!(
        seen[2].headers.get("idempotency-key").map(String::as_str),
        Some("idem-cand-2")
    );
    assert_eq!(seen[2].body["family"], "zen");
    assert_eq!(
        seen[3].start,
        "POST /v1/science/candidates/cand-2/qualify HTTP/1.1"
    );
    assert_eq!(seen[3].body, json!({ "gate": "mmlu-pro" }));
    assert_eq!(
        seen[4].start,
        "POST /v1/science/candidates/cand-2/retract HTTP/1.1"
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
async fn science_compare_takes_baseline_and_candidate() {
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
    assert_eq!(
        r3.content["error"]["code"], "INVALID_ARGS",
        "run_a/run_b are not parameters: {}",
        r3.content
    );

    let seen = served.await.expect("server");
    assert_eq!(
        seen[0].start,
        "GET /v1/science/compare?a=run-base-1&b=run-cand-2&project=zen5 HTTP/1.1"
    );
    assert_eq!(
        seen[1].start,
        "GET /v1/science/compare?a=run-alpha&b=run-beta HTTP/1.1"
    );
    assert_eq!(
        seen[0].headers.get("authorization").map(String::as_str),
        Some("Bearer sk-cmp")
    );
}

#[tokio::test]
async fn science_reports_no_api_key_when_unauthenticated() {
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
    let tool = ScienceTool::with_api(api);
    let res = tool.execute(json!({ "action": "runs" })).await.unwrap();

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
async fn science_record_and_run_never_auto_stamp_reserved_by_field() {
    let _g = env_guard().await;
    let (base, served) = serve_json(vec![
        (200, json!({ "ok": true, "run_id": "rec-1" })),
        (200, json!({ "ok": true, "run_id": "run-1", "state": "queued" })),
    ])
    .await;

    let tool = tool_for(&base, "sk-rec");
    let r1 = tool
        .execute(json!({
            "action": "record",
            "study_id": "s-1",
            "benchmark": "b-1",
            "system": "zen7",
            "body": { "kind": "eval", "metrics": { "acc": 0.9 } }
        }))
        .await
        .unwrap();
    assert_eq!(r1.content["ok"], true, "{}", r1.content);

    let r2 = tool
        .execute(json!({
            "action": "run",
            "kind": "bench",
            "command": "echo ok",
            "agent_harness": "antigravity",
            "agent_model": "zen7"
        }))
        .await
        .unwrap();
    assert_eq!(r2.content["ok"], true, "{}", r2.content);

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 2);
    for (idx, req) in seen.iter().enumerate() {
        assert!(
            req.start.starts_with("POST /v1/science/runs "),
            "req[{idx}] start={}",
            req.start
        );
        let body = &req.body;
        assert!(
            body.get("by").is_none(),
            "req[{idx}] must not auto-stamp server-reserved `by`: {body}"
        );
    }
}
