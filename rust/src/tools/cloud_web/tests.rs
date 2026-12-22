use super::*;

#[test]
fn schemas_shape() {
    assert_eq!(WebSearchTool::schema()["name"], "web_search");
    assert_eq!(
        WebSearchTool::schema()["inputSchema"]["required"][0],
        "query"
    );
    assert_eq!(WebReadTool::schema()["name"], "web_read");
    assert_eq!(WebReadTool::schema()["inputSchema"]["required"][0], "url");
    assert_eq!(ResearchTool::schema()["name"], "research");
    assert_eq!(
        ResearchTool::schema()["inputSchema"]["properties"]["mode"]["default"],
        "research"
    );
    assert_eq!(
        ResearchTool::schema()["inputSchema"]["properties"]["action"]["default"],
        "search"
    );
}

#[test]
fn names_are_stable() {
    assert_eq!(WebSearchTool::new().name(), "web_search");
    assert_eq!(WebReadTool::new().name(), "web_read");
    assert_eq!(ResearchTool::new().name(), "research");
}

#[test]
fn websearch_accepts_q_alias() {
    let a: WebSearchArgs = serde_json::from_value(json!({ "q": "hello" })).unwrap();
    assert_eq!(a.query.as_deref(), Some("hello"));
}

#[test]
fn research_accepts_q_alias_and_its_retired_mode_name() {
    let a: ResearchArgs = serde_json::from_value(json!({ "q": "hello", "mode": "DEEP " })).unwrap();
    assert_eq!(a.query.as_deref(), Some("hello"));
    assert_eq!(mode(a.mode.as_deref()).unwrap(), "research");
    assert_eq!(mode(None).unwrap(), "research");
    assert!(
        mode(Some("search")).is_err(),
        "a fast answer is web_search's door, not this one"
    );
}

/// The exact stream the server writes for one answer (cloud `apps/answer`),
/// terminated by the `[DONE]` sentinel that is NOT an event.
fn answer_stream() -> String {
    let src = json!({
        "url": "https://a.com/x", "title": "A", "snippet": "alpha",
        "engine": "bing", "favicon": "https://f/a"
    });
    [
        json!({ "type": "status", "stage": "planning", "detail": "3 topics" }),
        json!({ "type": "sources", "sources": [src] }),
        json!({ "type": "status", "stage": "answering" }),
        json!({ "type": "text", "delta": "Grounded " }),
        json!({ "type": "text", "delta": "answer" }),
        json!({ "type": "follow_ups", "questions": ["More?", "Why?"] }),
        json!({ "type": "done", "answer": "Grounded answer", "sources": [src] }),
    ]
    .iter()
    .map(|e| format!("data: {e}\n\n"))
    .collect::<String>()
        + "data: [DONE]\n\n"
}

#[test]
fn folds_the_ask_stream_into_a_cited_answer() {
    let data = fold(&crate::hanzo_api::frames(&answer_stream())).unwrap();
    assert_eq!(data["answer"], "Grounded answer");
    assert_eq!(data["mode"], "research");
    assert_eq!(data["complete"], true);
    assert_eq!(data["follow_ups"], json!(["More?", "Why?"]));
    // A source is exactly what a citation needs — url, title, favicon.
    assert_eq!(
        data["sources"],
        json!([{ "url": "https://a.com/x", "title": "A", "favicon": "https://f/a" }])
    );
}

#[test]
fn a_truncated_stream_still_answers_from_its_deltas() {
    let body = "data: {\"type\":\"text\",\"delta\":\"half an \"}\n\n\
                    data: {\"type\":\"text\",\"delta\":\"answer\"}\n\n";
    let data = fold(&crate::hanzo_api::frames(body)).unwrap();
    assert_eq!(data["answer"], "half an answer");
    assert_eq!(data["complete"], false);
}

#[test]
fn an_error_frame_and_an_empty_stream_are_failures() {
    let body = "data: {\"type\":\"error\",\"error\":\"401 sign in\"}\n\ndata: [DONE]\n\n";
    assert_eq!(
        fold(&crate::hanzo_api::frames(body)).unwrap_err(),
        "401 sign in"
    );
    assert!(fold(&[]).is_err(), "no frames is no answer");
}

/// Live end-to-end via the registry. Run: `cargo test -- --ignored`.
#[tokio::test]
#[ignore]
async fn live_research_via_registry() {
    let registry = crate::ToolRegistry::with_defaults();
    let out = registry
        .execute(
            "research",
            json!({ "q": "what is the hanzo answer engine" }),
        )
        .await
        .unwrap();
    assert_eq!(
        out.content["ok"], true,
        "research envelope: {}",
        out.content
    );
    let answer = out.content["data"]["answer"].as_str().unwrap_or_default();
    assert!(!answer.is_empty(), "expected a report");
    println!(
        "research: {} chars over {} sources",
        answer.len(),
        out.content["data"]["sources"]
            .as_array()
            .map_or(0, Vec::len)
    );
}

/// Live end-to-end via the registry. Run: `cargo test -- --ignored`.
#[tokio::test]
#[ignore]
async fn live_web_search_via_registry() {
    let registry = crate::ToolRegistry::with_defaults();
    let out = registry
        .execute("web_search", json!({ "q": "hanzo ai" }))
        .await
        .unwrap();
    assert_eq!(
        out.content["ok"], true,
        "web_search envelope: {}",
        out.content
    );
    let results = out.content["data"]["results"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(!results.is_empty(), "expected web results");
    println!("web_search returned {} results", results.len());
}

/// A local server answering every request with `reply(path)`; it records the paths.
async fn serve_paths(
    reply: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = text.split_whitespace().nth(1).unwrap_or("").to_string();
            log.lock().unwrap().push(path.clone());
            let (status, body) = reply(&path);
            let body = body.to_string();
            let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            let _ = sock.write_all(head.as_bytes()).await;
        }
    });
    (base, seen)
}

fn api_tool(base: &str) -> ResearchTool {
    ResearchTool::with_api(crate::hanzo_api::HanzoApi::with(
        base.to_string(),
        Some("sk-test".into()),
        None,
        None,
    ))
}

#[tokio::test]
async fn artifact_diary_exact_filter_and_limit() {
    let (base, seen) = serve_paths(|_| {
        (
            200,
            json!({"total":2,"data":[
                {"run_id":"a/b","project":"one"},{"run_id":"a/b","project":"one"}
            ]}),
        )
    })
    .await;
    let reply = api_tool(&base)
        .execute(json!({"action":"artifacts","run_id":"a/b",
            "project":"one","since":"123","limit":1}))
        .await
        .unwrap()
        .content;
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["data"]["total"], 2);
    assert_eq!(reply["data"]["data"].as_array().unwrap().len(), 1);
    let path = &seen.lock().unwrap()[0];
    assert!(
        path.contains("run=a%2Fb") && path.contains("project=one") && path.contains("since=123")
    );
}

#[tokio::test]
async fn artifact_diary_refuses_unscoped_upstream_data() {
    let (base, _) = serve_paths(|_| {
        (
            200,
            json!({"data":[{"run_id":"elsewhere","project":"them"}]}),
        )
    })
    .await;
    for mut filter in [
        json!({"run_id":"mine"}),
        json!({"project":"us"}),
        json!({"since":"x"}),
        json!({"limit":-2}),
    ] {
        filter["action"] = json!("artifacts");
        let reply = api_tool(&base).execute(filter).await.unwrap().content;
        assert_eq!(reply["ok"], false);
        assert!(!reply.to_string().contains("elsewhere"));
    }
}

// Synthetic bytes only. A successful response can still be the wrong receipt.
async fn proof_server(
    status: u16,
    answer: Value,
) -> (ResearchTool, tokio::task::JoinHandle<(String, Value)>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tool = api_tool(&format!("http://{}", listener.local_addr().unwrap()));
    let task = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        while !buf.ends_with(b"\r\n\r\n") {
            assert!(buf.len() < 8192);
            buf.push(sock.read_u8().await.unwrap());
        }
        let h = String::from_utf8(buf).unwrap().to_ascii_lowercase();
        let n = h
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .unwrap_or("0");
        let mut payload = vec![0; n.parse().unwrap()];
        sock.read_exact(&mut payload).await.unwrap();
        let body = answer.to_string();
        let reply = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(reply.as_bytes()).await.unwrap();
        (h, serde_json::from_slice(&payload).unwrap_or(Value::Null))
    });
    (tool, task)
}

#[tokio::test]
async fn artifact_scoped_upload_enforces_receipt_and_suppresses_echo() {
    use sha2::{Digest, Sha256};
    let hash = format!("{:x}", Sha256::digest(b"abc"));
    let rev = "c".repeat(40);
    let address = format!("sha256:{hash}");
    let (tool, request) = proof_server(
        201,
        json!({"sha256":hash,"ref":address,
            "content":"sensitive","created":false,"rolled_up":true}),
    )
    .await;
    let out = tool
        .execute(
            json!({"action":"artifacts","content_b64":"YWJj","kind":"report",
            "run_id":"one","project":"ours","git_sha":rev,
            "sha256":format!("sha256:{}",hash.to_uppercase())}),
        )
        .await
        .unwrap()
        .content;
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["data"]["verified"], true);
    assert_eq!(out["data"]["sha256"], hash);
    assert_eq!(out["data"]["size"], 3);
    assert_eq!(out["data"]["created"], false);
    assert!(!out.to_string().contains("sensitive"));
    let (header, body) = request.await.unwrap();
    assert!(header.starts_with("post /v1/research/artifacts "));
    assert!(header.contains("x-project-id: ours\r\n"));
    assert_eq!(
        body,
        json!({"content":"YWJj","kind":"report","visibility":"private",
            "git_sha":rev,"sha256":hash,"run_id":"one"})
    );

    let (read, request) = proof_server(404, json!({})).await;
    let resp = read
        .execute(json!({"action":"artifacts","sha256":hash,"project":"ours"}))
        .await
        .unwrap();
    assert_eq!(resp.content["ok"], false);
    let (header, _) = request.await.unwrap();
    assert!(header.starts_with("get /v1/research/artifacts/"));
    assert!(header.contains("x-project-id: ours\r\n"));
}

#[tokio::test]
async fn artifact_upload_rejects_missing_wrong_or_public_receipts() {
    use sha2::{Digest, Sha256};
    let h = format!("{:x}", Sha256::digest(b"abc"));
    let a = format!("sha256:{h}");
    for (status, body) in [
        (200, json!({"ok":true})),
        (200, json!({"sha256":h,"ref":"sha256:bad"})),
        (200, json!({"sha256":h,"ref":a,"project":"somebody"})),
        (200, json!({"sha256":h,"ref":a,"content_sha256":"bad"})),
        (200, json!({"sha256":h,"ref":a,"visibility":"public"})),
        (200, json!({"sha256":h,"ref":a,"ok":false})),
        (500, json!({"sha256":h,"ref":a,"error":"sensitive"})),
    ] {
        let (tool, request) = proof_server(status, body).await;
        let out = tool
            .execute(json!({"action":"artifacts","content_b64":"YWJj","project":"ours"}))
            .await
            .unwrap()
            .content;
        assert_eq!(out["ok"], false, "{out}");
        assert!(!out.to_string().contains("sensitive"));
        request.await.unwrap();
    }
}

#[tokio::test]
async fn artifact_upload_validates_before_network() {
    let tool = api_tool("http://127.0.0.1:1");
    for (mut args, expected) in [
        (json!({"content_b64":""}), "base64"),
        (json!({"content_b64":"!!"}), "base64"),
        (
            json!({"content_b64":"YWJj","sha256":"0".repeat(64)}),
            "digest",
        ),
        (
            json!({"content_b64":"YWJj","project":"bad\nname"}),
            "project",
        ),
        (json!({"content_b64":"YWJj","git_sha":"nonsense"}), "commit"),
    ] {
        args["action"] = json!("artifacts");
        let out = tool.execute(args).await.unwrap().content;
        assert_eq!(out["ok"], false);
        assert!(out.to_string().contains(expected), "{out}");
    }
}

async fn artifact_reply(status: u16, body: &[u8], len: Option<usize>) -> ResearchTool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let t = api_tool(&format!("http://{}", listener.local_addr().unwrap()));
    let body = body.to_vec();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            assert!(header.len() < 8192);
            header.push(sock.read_u8().await.unwrap());
        }
        let request = String::from_utf8(header).unwrap();
        assert!(request.starts_with("GET /v1/research/artifacts/"));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-test"));
        let head = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            len.unwrap_or(body.len())
        );
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.write_all(&body).await;
    });
    t
}

#[tokio::test]
async fn artifact_binary_and_line_oriented_bytes_roundtrip() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    for bytes in [
        b"{\"a\":1}\n{\"b\":2}\n".as_slice(),
        b"\0\xff\x01",
        b"execution.log\n",
    ] {
        let tool = artifact_reply(200, bytes, None).await;
        let sha = format!("{:x}", Sha256::digest(bytes));
        let answer = tool
            .execute(json!({"action":"artifacts","sha256":format!("sha256:{sha}")}))
            .await
            .unwrap()
            .content;
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["data"]["sha256"], sha);
        assert_eq!(answer["data"]["size"], bytes.len());
        assert_eq!(answer["data"]["content_b64"], STANDARD.encode(bytes));
    }
}

#[tokio::test]
async fn artifact_preserves_json_compatibility_and_offers_receipt_or_exact_bytes() {
    use sha2::{Digest, Sha256};
    let bytes = b"{ \"status\": \"error\", \"item\": 17 }\n";
    let sha = format!("{:X}", Sha256::digest(bytes));
    for mode in ["auto", "base64", "receipt"] {
        let tool = artifact_reply(200, bytes, None).await;
        let answer = tool
            .execute(json!({"action":"artifacts","sha256":sha,"artifact_format":mode}))
            .await
            .unwrap()
            .content;
        assert_eq!(answer["ok"], true, "{answer}");
        let d = &answer["data"];
        if mode == "auto" {
            assert_eq!(d["item"], 17);
        } else {
            assert_eq!(d["sha256"], sha.to_ascii_lowercase());
            assert_eq!(d["size"], bytes.len());
            assert_eq!(d.get("content_b64").is_some(), mode == "base64");
        }
    }
}

#[tokio::test]
async fn artifact_validation_rejects_paths_errors_and_wrong_bytes_without_disclosure() {
    let sha = "0".repeat(64);
    let (base, seen) = serve_paths(|_| (404, json!({}))).await;
    let t = api_tool(&base);
    for args in [
        json!({"sha256":"../../models"}),
        json!({"sha256":sha,"artifact_format":"raw"}),
    ] {
        let mut arg = args;
        arg["action"] = json!("artifacts");
        assert_eq!(t.execute(arg).await.unwrap().content["ok"], false);
    }
    assert!(seen.lock().unwrap().is_empty());
    for (status, len) in [
        (200, None),
        (206, None),
        (401, None),
        (404, None),
        (200, Some(16 * 1024 * 1024 + 1)),
    ] {
        let tool = artifact_reply(status, b"do-not-leak", len).await;
        let answer = tool
            .execute(json!({"action":"artifacts","sha256":sha}))
            .await
            .unwrap()
            .content;
        assert_eq!(answer["ok"], false);
        assert!(!answer.to_string().contains("do-not-leak"));
    }
}

fn record(id: &str) -> Value {
    json!({
        "execution": {"workflowId": id, "runId": id},
        "status": "ACTIVITY_TASK_STATE_COMPLETED",
        "taskQueue": "queue:host-a.p3",
        "startTime": "2026-12-01T00:00:00Z",
        "input": {"command": "run-it", "study_id": "st-1"},
        "result": {"exit_code": 0},
    })
}

#[tokio::test]
async fn a_cursor_or_page_size_returns_the_servers_raw_page_and_full_returns_the_raw_record() {
    let (base, seen) = serve_paths(|path| {
        if path.contains("/v1/research/") || path.contains("/v1/science/") {
            (404, json!({"error": "not found"}))
        } else if path.contains("/activities/") {
            (200, record("job-1"))
        } else {
            (
                200,
                json!({"activities": [record("job-1")], "nextCursor": "n2"}),
            )
        }
    })
    .await;
    let t = api_tool(&base);
    for args in [
        json!({"action":"jobs","subaction":"list","page_size":5}),
        json!({"action":"jobs","subaction":"list","cursor":"c1"}),
    ] {
        let r = t.execute(args).await.unwrap().content;
        assert_eq!(r["data"]["nextCursor"], "n2", "{r}");
        assert_eq!(
            r["data"]["activities"][0]["input"]["command"], "run-it",
            "the raw page, not the summary"
        );
    }
    assert!(seen.lock().unwrap()[0].contains("pageSize=5"));
    assert!(seen.lock().unwrap()[1].contains("cursor=c1"));

    let full = t
        .execute(json!({"action":"status","id":"job-1","full":true}))
        .await
        .unwrap()
        .content;
    assert_eq!(full["data"]["kind"], "job", "{full}");
    assert_eq!(full["data"]["data"]["result"]["exit_code"], 0, "{full}");
    assert_eq!(full["data"]["data"]["input"]["study_id"], "st-1");
    let brief = t
        .execute(json!({"action":"status","id":"job-1"}))
        .await
        .unwrap()
        .content;
    assert!(
        brief["data"]["data"].get("input").is_none()
            && brief["data"]["data"].get("command").is_none(),
        "{brief}"
    );
}

#[tokio::test]
async fn queue_reads_find_the_served_namespace_once_and_pin_its_cursor() {
    let (base, seen) = serve_paths(|path| {
        if path.starts_with("/v1/flow/") {
            return (404, json!({"error": "not found"}));
        }
        if path.contains("cursor=next") {
            (200, json!({"activities": [record("fresh")]}))
        } else {
            (
                200,
                json!({"activities": [record("older")], "nextCursor": "next"}),
            )
        }
    })
    .await;
    let r = api_tool(&base)
        .execute(json!({"action":"jobs"}))
        .await
        .unwrap()
        .content;
    assert_eq!(r["data"]["namespace"], "gpu-jobs", "{r}");
    assert_eq!(r["data"]["fetched"], 2);
    assert_eq!(r["data"]["truncated"], false);
    assert_eq!(r["data"]["data"][0]["id"], "older");
    let paths = seen.lock().unwrap();
    assert_eq!(paths.len(), 3);
    assert!(paths[0].starts_with(FLOW_ACTIVITIES_PATH));
    assert!(paths[1..]
        .iter()
        .all(|p| p.starts_with("/v1/workflow/namespaces/gpu-jobs/activities?")));
}

#[tokio::test]
async fn queue_reads_no_route_switch_on_authorization_outages_or_bad_pages() {
    for code in [401, 402, 403, 429, 500, 502, 504] {
        let (base, seen) = serve_paths(move |_| (code, json!({"error":"not found"}))).await;
        let r = api_tool(&base)
            .execute(json!({"action":"jobs"}))
            .await
            .unwrap()
            .content;
        assert_eq!(r["ok"], false, "{r}");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
    for page in [
        json!({}),
        json!({"data":[]}),
        json!({"activities":[null]}),
        json!({"activities":[],"nextCursor":42}),
        json!({"activities":[],"nextPageToken":"lost"}),
    ] {
        let (base, seen) = serve_paths(move |_| (200, page.clone())).await;
        let r = api_tool(&base)
            .execute(json!({"action":"jobs"}))
            .await
            .unwrap()
            .content;
        assert_eq!(r["ok"], false, "{r}");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn queue_reads_do_not_restart_midstream_or_convert_broken_pages_to_empty() {
    let (base, seen) = serve_paths(|p| {
        if p.contains("cursor=") {
            (404, json!({"error":"not found"}))
        } else {
            (200, json!({"activities":[record("j")],"nextCursor":"a"}))
        }
    })
    .await;
    let r = api_tool(&base)
        .execute(json!({"action":"jobs"}))
        .await
        .unwrap()
        .content;
    assert_eq!(r["ok"], false);
    assert_eq!(seen.lock().unwrap().len(), 2);
    let (base, seen) =
        serve_paths(|_| (200, json!({"activities":[record("j")],"nextCursor":"a"}))).await;
    let r = api_tool(&base)
        .execute(json!({"action":"jobs"}))
        .await
        .unwrap()
        .content;
    assert_eq!(r["data"]["truncated"], true, "{r}");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn queue_reads_match_device_lanes_and_keep_raw_pages_unfiltered_only() {
    let dev = "dev_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let (base, seen) = serve_paths(move |_| {
        let lanes = [
            format!("gpu:{dev}"),
            format!("queue:org.{dev}.p4"),
            format!("queue:{dev}.other.p3"),
            format!("gpu:{dev}2"),
            format!("hanzod:{dev}.high"),
        ];
        let rows: Vec<_> = lanes
            .iter()
            .enumerate()
            .map(|(i, lane)| {
                let mut row = record(&format!("j{i}"));
                row["taskQueue"] = json!(lane);
                row["input"]["target_machine"] = json!(dev);
                row["status"] = json!("ACTIVITY_TASK_STATE_STARTED");
                row
            })
            .collect();
        (200, json!({"activities":rows}))
    })
    .await;
    let t = api_tool(&base);
    let r = t
        .execute(json!({"action":"jobs","target":dev,"status":"running"}))
        .await
        .unwrap()
        .content;
    let rows = r["data"]["data"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["j4", "j1", "j0"]
    );
    for args in [
        json!({"action":"jobs","target":dev,"page_size":5}),
        json!({"action":"jobs","cursor":"c","study_id":"s"}),
        json!({"action":"jobs","page_size":0}),
    ] {
        let r = t.execute(args).await.unwrap().content;
        assert_eq!(r["error"]["code"], "INVALID_ARGS", "{r}");
    }
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn queue_reads_strip_lease_tokens_and_reject_a_mismatched_execution() {
    let (base, _) = serve_paths(|path| {
        if !path.starts_with(FLOW_ACTIVITIES_PATH) {
            return (404, json!({}));
        }
        let mut job = record("id");
        job["leaseToken"] = json!("worker-private");
        job["lease_token"] = json!("worker-private");
        if path.contains("/activities/") {
            (200, job)
        } else {
            (200, json!({"activities":[job]}))
        }
    })
    .await;
    let t = api_tool(&base);
    for args in [
        json!({"action":"status","id":"id","full":true}),
        json!({"action":"jobs","page_size":1}),
    ] {
        let r = t.execute(args).await.unwrap().content;
        assert_eq!(r["ok"], true, "{r}");
        assert!(!r.to_string().contains("worker-private"));
    }
    let r = t
        .execute(json!({"action":"status","id":"id","run_id":"other"}))
        .await
        .unwrap()
        .content;
    assert_eq!(r["error"]["code"], "UPSTREAM", "{r}");
}

#[tokio::test]
async fn queue_reads_never_route_writes_to_another_namespace() {
    for args in [
        json!({"action":"jobs","subaction":"submit","class":"p4","target":"any","memory_gb":1,"command":"echo x"}),
        json!({"action":"jobs","subaction":"cancel","id":"j","run_id":"r"}),
        json!({"action":"jobs","subaction":"cancel","id":"j"}),
        json!({"action":"schedule","subaction":"trigger","id":"j"}),
    ] {
        let (base, seen) = serve_paths(|_| (404, json!({"error":"not found"}))).await;
        let r = api_tool(&base).execute(args).await.unwrap().content;
        assert_eq!(r["ok"], false, "{r}");
        let paths = seen.lock().unwrap();
        assert_eq!(paths.len(), 1);
        assert!(paths[0].starts_with("/v1/flow/"));
    }
}

#[tokio::test]
async fn queue_reads_resolve_status_on_the_served_queue_and_keep_run_pins() {
    let (base, seen) = serve_paths(|path| {
        if !path.starts_with("/v1/workflow/") {
            return (404, json!({"error":"not found"}));
        }
        let mut job = record("id");
        job["execution"]["runId"] = json!("attempt-2");
        if path.contains("/activities/id/attempt-2") {
            (200, job)
        } else if path.contains("/activities/") {
            (404, json!({"error":"not found"}))
        } else {
            (200, json!({"activities":[job]}))
        }
    })
    .await;
    let t = api_tool(&base);
    let r = t
        .execute(json!({"action":"status","id":"id"}))
        .await
        .unwrap()
        .content;
    assert_eq!(r["data"]["data"]["id"], "id", "{r}");
    let r = t
        .execute(json!({"action":"status","id":"id","run_id":"attempt-1"}))
        .await
        .unwrap()
        .content;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .filter(|p| p.ends_with("/id/attempt-2"))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_listing_cut_by_the_page_cap_says_truncated_with_the_real_count() {
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = n.clone();
    let (base, _) = serve_paths(move |path| {
        if path.contains("/activities/")
            || path.contains("/v1/research/")
            || path.contains("/v1/science/")
        {
            return (404, json!({"error": "not found"}));
        }
        let i = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        (
            200,
            json!({"activities": [record(&format!("old-{i}"))], "nextCursor": format!("c{i}")}),
        )
    })
    .await;
    let t = api_tool(&base);
    let r = t
        .execute(json!({"action":"jobs","subaction":"list","limit":3}))
        .await
        .unwrap()
        .content;
    assert_eq!(r["data"]["truncated"], true, "{r}");
    assert_eq!(r["data"]["fetched"], MAX_LIST_PAGES);
    // A job that is not in a cut listing is not reported as absent.
    let g = t
        .execute(json!({"action":"status","id":"recent-job"}))
        .await
        .unwrap()
        .content;
    assert!(
        g["error"]["message"]
            .as_str()
            .unwrap()
            .contains("truncated"),
        "{g}"
    );
}
