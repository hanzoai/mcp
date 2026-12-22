use super::*;

fn devices() -> Value {
    json!({ "devices": [
        { "name": "alpha", "id": DEV_A, "state": "online" },
        { "name": "Beta", "id": DEV_B, "state": "online" },
    ] })
}

fn submit(target: Option<&str>) -> Value {
    let mut args =
        json!({ "action": "jobs", "subaction": "submit", "command": "echo hi", "memory_gb": 8 });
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
        let r = tool_for(&base, "sk-test")
            .execute(submit(target))
            .await
            .unwrap();
        assert_eq!(r.content["ok"], true, "{}", r.content);
        let seen = served.await.expect("server");
        assert_eq!(seen.len(), 1, "no devices lookup for {target:?}");
        assert_eq!(
            seen[0].start,
            "POST /v1/flow/namespaces/runs/activities HTTP/1.1"
        );
        let want = format!("queue:{}.p2", target.unwrap_or("any"));
        assert_eq!(seen[0].body["taskQueue"], want);
    }
}

#[tokio::test]
async fn submit_resolves_a_name_and_name_dot_local_to_the_device_id() {
    let _g = env_guard().await;
    for target in ["alpha", "ALPHA.local"] {
        let (base, served) =
            serve_json(vec![(200, devices()), (200, json!({ "activityId": "j" }))]).await;
        let r = tool_for(&base, "sk-test")
            .execute(submit(Some(target)))
            .await
            .unwrap();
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
    let r = tool_for(&base, "sk-test")
        .execute(submit(Some("gamma")))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], false);
    assert_eq!(r.content["error"]["code"], "INVALID_ARGS");
    assert!(
        r.content["error"]["message"]
            .as_str()
            .unwrap()
            .contains("known machines: alpha, Beta"),
        "{}",
        r.content
    );
    assert_eq!(served.await.expect("server").len(), 1);
}

#[tokio::test]
async fn submit_refuses_an_ambiguous_name_listing_candidate_ids_and_never_posts() {
    let _g = env_guard().await;
    let mut d = devices();
    d["devices"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "name": "alpha.local", "id": SRC_C }));
    let (base, served) = serve_json(vec![(200, d)]).await;
    let r = tool_for(&base, "sk-test")
        .execute(submit(Some("alpha")))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], false);
    assert!(
        r.content["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&format!("{DEV_A}, {SRC_C}")),
        "{}",
        r.content
    );
    assert_eq!(served.await.expect("server").len(), 1);
}

#[tokio::test]
async fn jobs_list_resolves_a_name_to_the_id_the_queue_carries() {
    let _g = env_guard().await;
    let job = |id: &str, queue: &str| json!({ "execution": { "workflowId": id, "runId": id }, "status": "ACTIVITY_TASK_STATE_STARTED", "taskQueue": queue });
    let (base, _served) = serve_json(vec![
        (200, devices()),
        (200, json!({ "activities": [job("on-a", &format!("queue:{DEV_A}.p1")), job("on-b", &format!("queue:{DEV_B}.p1"))] })),
    ])
    .await;
    let r = tool_for(&base, "sk-test")
        .execute(json!({ "action": "jobs", "subaction": "list", "target": "alpha" }))
        .await
        .unwrap();
    let ids: Vec<&str> = r.content["data"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["id"].as_str().unwrap())
        .collect();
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

#[tokio::test]
async fn scientist_report_uses_every_filtered_page_once() {
    let _g = env_guard().await;
    let row = |id: &str| json!({"id":id,"project":"org","study":"s","benchmark":"b"});
    let (base, served) = serve_json(vec![
        (200, json!({"total":2,"data":[row("a")],"next":"opaque+/="})),
        (200, json!({"total":2,"data":[row("z")]})),
    ])
    .await;
    let tool = tool_for(&base, "sk-test");
    let report = tool
        .execute(json!({"action":"scientists","study_id":"s","benchmark":"b","project":"org"}))
        .await
        .unwrap();
    assert_eq!(
        report.content["data"]["unattributed_run_ids"],
        json!(["a", "z"]),
        "{}",
        report.content
    );
    assert_eq!(report.content["data"]["ranking"], false);
    let seen = served.await.unwrap();
    assert_eq!(seen.len(), 2);
    let first = "GET /v1/research/runs?benchmark=b&study=s&limit=200&project=org";
    assert_eq!(seen[0].start, format!("{first} HTTP/1.1"));
    assert_eq!(
        seen[1].start,
        format!("{first}&cursor=opaque%2B%2F%3D HTTP/1.1")
    );
}

#[tokio::test]
async fn scientist_report_never_releases_partial_or_out_of_scope_groups() {
    let _g = env_guard().await;
    let row = json!({"id":"a","project":"org","study":"s","benchmark":"b"});
    for (code, body) in [
        (200, json!({"total":2,"data":[row]})),
        (
            200,
            json!({"total":2,"data":[{"id":"b","project":"other","study":"s","benchmark":"b"}]}),
        ),
        (
            200,
            json!({"total":3,"data":[{"id":"b","project":"org","study":"s","benchmark":"b"}]}),
        ),
        (403, json!({"error":"denied"})),
    ] {
        let (base, served) = serve_json(vec![
            (200, json!({"total":2,"data":[row],"next":"c"})),
            (code, body),
        ])
        .await;
        let tool = tool_for(&base, "sk-test");
        let r = tool
            .execute(json!({"action":"scientists","study_id":"s","benchmark":"b","project":"org"}))
            .await
            .unwrap();
        assert_eq!(r.content["ok"], false);
        assert!(r.content["data"].is_null());
        if code == 200 {
            assert_eq!(r.content["error"]["code"], "INCOMPLETE");
        }
        assert_eq!(served.await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn runs_round_trips_page_and_repeats_filters() {
    let _g = env_guard().await;
    let body = json!({"data":[{"id":"b"}],"total":4,"next":"opaque+next=",
                      "completion":{"complete":1,"unknown":3}});
    let (base, served) = serve_json(vec![(200, body.clone())]).await;
    let tool = tool_for(&base, "sk-test");
    let page = tool
        .execute(json!({
            "action":"runs", "study_id":"s/a","project":"demo","category":"medium",
            "metric":"pass@1", "candidate":"sha256:test","view":"summary","page_size":1,
            "since":"2026-12-01T12:00:00+07:00","until":"2026-12-21T00:00:00Z",
            "cursor":"opaque+cursor/= &x"
        }))
        .await
        .unwrap();
    assert_eq!(page.content["data"], body);
    let seen = served.await.unwrap();
    assert_eq!(seen.len(), 1);
    let query = &seen[0].start;
    for part in [
        "study=s%2Fa",
        "project=demo",
        "category=medium",
        "metric=pass%401",
        "view=summary",
        "candidate=sha256%3Atest",
        "limit=1",
        "cursor=opaque%2Bcursor%2F%3D+%26x",
        "since=2026-12-01T12%3A00%3A00%2B07%3A00",
        "until=2026-12-21T00%3A00%3A00Z",
    ] {
        assert!(
            query.replace("%20", "+").contains(part),
            "missing {part} in {query}"
        );
    }
}

#[tokio::test]
async fn runs_rejects_ambiguous_or_malformed_pages_offline() {
    let _g = env_guard().await;
    let tool = tool_for("http://127.0.0.1:1", "sk-test");
    for mut arg in [
        json!({"page_size":0}),
        json!({"pageSize":201}),
        json!({"limit":201}),
        json!({"cursor":" "}),
        json!({"limit":2,"page_size":1}),
        json!({"view":"recent"}),
    ] {
        arg["action"] = json!("runs");
        let r = tool.execute(arg).await.unwrap();
        assert_eq!(r.content["error"]["code"], "INVALID_ARGS", "{}", r.content);
    }
}

#[tokio::test]
async fn expected_runs_preserves_all_statuses_and_filters() {
    let _g = env_guard().await;
    let candidate = format!("sha256:{}", "a".repeat(64));
    let row = json!({"project": "lab", "run_id": "r+1", "study": "trial/1",
                     "candidate":candidate, "benchmark":"fixture", "status":"missing"});
    let body = json!({"data":[row],"total":1,"complete":0,"missing":1,"unresolved":1});
    let (base, served) = serve_json(vec![(200, body.clone())]).await;
    let tool = tool_for(&base, "sk-test");
    let list = tool
        .execute(json!({"action":"expected_runs","project":"lab",
                                   "study":"trial/1","run_id":"r+1","candidate":candidate}))
        .await
        .unwrap();
    assert_eq!(list.content["ok"], true, "{:?}", list.content);
    assert_eq!(list.content["data"], body);
    let seen = served.await.unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].start,
        format!("GET /v1/research/expected-runs?project=lab&study=trial%2F1&run_id=r%2B1&candidate=sha256%3A{} HTTP/1.1", "a".repeat(64)));
}

#[tokio::test]
async fn expected_runs_rejects_writes_and_ambiguous_filters_offline() {
    let _g = env_guard().await;
    let tool = tool_for("http://127.0.0.1:1", "sk-test");
    for mut request in [
        json!({}),
        json!({"id":"r","run_id":"other"}),
        json!({"study":"s","body":{}}),
        json!({"study":"s","subaction":"create"}),
        json!({"project":"p","limit":1}),
        json!({"study":"s","benchmark":"unsupported"}),
        json!({"candidate":"abc"}),
        json!({"run_id":" "}),
        json!({"run_id":"one", "study_id":"a","study":"b"}),
    ] {
        request["action"] = json!("expected_runs");
        let reply = tool.execute(request).await.unwrap();
        assert_eq!(reply.content["ok"], false);
        assert_eq!(
            reply.content["error"]["code"], "INVALID_ARGS",
            "{:?}",
            reply.content
        );
    }
}

#[tokio::test]
async fn expected_runs_never_treats_missing_history_as_permission() {
    let _g = env_guard().await;
    let row = json!({"project":"lab","run_id":"r","study":"s","benchmark":"fixture",
                     "candidate":format!("sha256:{}", "a".repeat(64)), "status":"complete"});
    let mut wrong = row.clone();
    wrong["run_id"] = json!("wrong");
    let (base, served) = serve_json(vec![
        (
            200,
            json!({"data":[],"total":1,"complete":0,"missing":1,"unresolved":1}),
        ),
        (
            200,
            json!({"data":[row],"total":1,"complete":0,"missing":1,"unresolved":1}),
        ),
        (
            200,
            json!({"data":[wrong],"total":1,"complete":1,"missing":0,"unresolved":0}),
        ),
        (
            200,
            json!({"data":[row,row],"total":2,"complete":2,"missing":0,"unresolved":0}),
        ),
        (
            200,
            json!({"data":null,"total":0,"complete":0,"missing":0,"unresolved":0}),
        ),
        (404, json!({"error":"unavailable"})),
        (
            200,
            json!({"data":[],"total":0,"complete":0,"missing":0,"unresolved":0}),
        ),
    ])
    .await;
    let tool = tool_for(&base, "sk-test");
    for _ in 0..6 {
        let reply = tool
            .execute(json!({"action":"expected_runs","run_id":"r"}))
            .await
            .unwrap();
        assert_eq!(reply.content["ok"], false);
        assert!(reply.content.get("data").is_none_or(Value::is_null));
    }
    let empty = tool
        .execute(json!({"action":"expected_runs","run_id":"r"}))
        .await
        .unwrap();
    assert_eq!(empty.content["ok"], true);
    assert_eq!(empty.content["data"]["total"], 0);
    assert_eq!(served.await.unwrap().len(), 7);
}

#[tokio::test]
async fn empty_artifact_page_requires_explicit_zero_and_no_cursor() {
    let _g = env_guard().await;
    let pages = vec![
        (200, json!({"data":null,"total":0})),
        (200, json!({"data":null,"total":1})),
        (200, json!({"data":null,"total":false})),
        (200, json!({"data":null})),
        (200, json!({"total":0})),
        (200, json!({"data":null,"total":0,"next_cursor":"more"})),
        (200, json!({"data":[],"total":3})),
        (200, json!({"data":[{"run_id":"r"}],"total":1})),
    ];
    let (base, served) = serve_json(pages).await;
    let tool = tool_for(&base, "sk-archives");
    for i in 0..8 {
        let got = tool
            .execute(json!({"action":"artifacts","run_id":"r"}))
            .await
            .unwrap();
        assert_eq!(got.content["ok"], i == 0 || i == 7, "case {i}");
        if i == 0 {
            assert_eq!(got.content["data"], json!({"data":[],"total":0}));
        }
    }
    assert_eq!(served.await.unwrap().len(), 8);
}
