//! Integration tests for canonical `msg` and `jobs` tools registered in `ToolRegistry`.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use hanzo_mcp::{ToolRegistry, CANONICAL_TOOLS};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

static ENV: Mutex<()> = Mutex::new(());

fn own_env() -> MutexGuard<'static, ()> {
    ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Seen {
    start: String,
    headers: HashMap<String, String>,
    body: Option<Value>,
}

async fn serve_sequence(responses: Vec<(String, Value)>) -> (String, JoinHandle<Vec<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));

    let task = tokio::spawn(async move {
        let mut seen = Vec::with_capacity(responses.len());
        for (status, reply) in responses {
            let (mut sock, _) = listener.accept().await.expect("accept");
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
            let body = (len > 0)
                .then(|| serde_json::from_slice(&raw[head..head + len]).expect("json body"));

            let payload = reply.to_string();
            sock.write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                )
                .as_bytes(),
            )
            .await
            .expect("write reply");
            sock.shutdown().await.expect("shutdown");
            seen.push(Seen {
                start,
                headers,
                body,
            });
        }
        seen
    });

    (base, task)
}

#[test]
fn msg_and_jobs_are_advertised_in_canonical_25_tool_surface() {
    let registry = ToolRegistry::with_defaults();
    let defs = registry.get_definitions();
    assert_eq!(CANONICAL_TOOLS.len(), 25);
    assert_eq!(defs.len(), 25);

    let msg = defs
        .iter()
        .find(|d| d["name"] == "msg")
        .expect("msg is advertised");
    assert_eq!(
        msg["inputSchema"]["properties"]["action"]["enum"],
        json!([
            "send",
            "inbox",
            "read",
            "reply",
            "broadcast",
            "ack",
            "channels"
        ])
    );

    let jobs = defs
        .iter()
        .find(|d| d["name"] == "jobs")
        .expect("jobs is advertised");
    assert_eq!(
        jobs["inputSchema"]["properties"]["action"]["enum"],
        json!(["submit", "status", "list", "logs", "wait", "cancel", "machines"])
    );
}

#[tokio::test]
async fn msg_routes_send_inbox_reply_broadcast_ack_and_channels_over_api() {
    let _guard = own_env();
    let (base, served) = serve_sequence(vec![
        ("200 OK".into(), json!({ "id": "m-1", "ok": true })),
        ("200 OK".into(), json!({ "messages": [{ "id": "m-1" }] })),
        ("200 OK".into(), json!({ "id": "m-2", "thread_id": "m-1" })),
        ("200 OK".into(), json!({ "delivered": 3 })),
        ("200 OK".into(), json!({ "id": "m-1", "acked": true })),
        ("200 OK".into(), json!({ "id": "m-2", "acked": true })),
        ("200 OK".into(), json!({ "channels": ["ops", "eng"] })),
    ])
    .await;

    std::env::remove_var("HANZO_API_KEY_FILE");
    std::env::set_var("HANZO_API_BASE", &base);
    std::env::set_var("HANZO_API_KEY", "sk-msg-test");
    std::env::set_var("HANZO_ORG", "acme");

    let registry = ToolRegistry::with_defaults();

    let send = registry
        .execute(
            "msg",
            json!({
                "action": "send",
                "to": "agent-2",
                "channel": "ops",
                "body": "ready",
                "thread_id": "thr-1",
                "role": "coordinator",
                "from": "agent-1",
                "machine": "node-a",
                "metadata": { "tag": "ci" }
            }),
        )
        .await
        .unwrap();
    assert_eq!(send.content["ok"], true);
    assert_eq!(
        send.content["meta"],
        json!({ "tool": "msg", "action": "send" })
    );

    let inbox = registry
        .execute(
            "msg",
            json!({
                "action": "inbox",
                "channel": "ops",
                "unread_only": true,
                "limit": 10
            }),
        )
        .await
        .unwrap();
    assert_eq!(inbox.content["ok"], true);

    let reply = registry
        .execute(
            "msg",
            json!({
                "action": "reply",
                "id": "m-1",
                "body": "copy that",
                "from": "agent-2",
                "role": "worker"
            }),
        )
        .await
        .unwrap();
    assert_eq!(reply.content["ok"], true);

    let bcast = registry
        .execute(
            "msg",
            json!({
                "action": "broadcast",
                "channel": "ops",
                "body": "deploy complete"
            }),
        )
        .await
        .unwrap();
    assert_eq!(bcast.content["ok"], true);

    let ack = registry
        .execute("msg", json!({ "action": "ack", "ids": ["m-1", "m-2"] }))
        .await
        .unwrap();
    assert_eq!(ack.content["ok"], true);
    assert_eq!(ack.content["data"]["count"], 2);
    assert_eq!(ack.content["data"]["acked"], json!(["m-1", "m-2"]));

    let channels = registry
        .execute("msg", json!({ "action": "channels" }))
        .await
        .unwrap();
    assert_eq!(channels.content["ok"], true);

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 7);
    assert_eq!(seen[0].start, "POST /v1/agents/msg HTTP/1.1");
    assert_eq!(
        seen[0].headers.get("authorization").map(String::as_str),
        Some("Bearer sk-msg-test")
    );
    assert_eq!(
        seen[0].headers.get("x-org-id").map(String::as_str),
        Some("acme")
    );
    assert_eq!(
        seen[1].start,
        "GET /v1/agents/msg?channel=ops&unread_only=true&limit=10 HTTP/1.1"
    );
    assert_eq!(seen[2].start, "POST /v1/agents/msg/m-1/reply HTTP/1.1");
    assert_eq!(seen[3].start, "POST /v1/agents/msg/broadcast HTTP/1.1");
    assert_eq!(seen[4].start, "POST /v1/agents/msg/m-1/ack HTTP/1.1");
    assert_eq!(seen[5].start, "POST /v1/agents/msg/m-2/ack HTTP/1.1");
    assert_eq!(seen[6].start, "GET /v1/agents/msg/channels HTTP/1.1");
}

#[tokio::test]
async fn jobs_routes_all_actions_and_handles_401_signed_out() {
    let _guard = own_env();
    let (base, served) = serve_sequence(vec![
        (
            "200 OK".into(),
            json!({ "id": "job-1", "status": "queued" }),
        ),
        (
            "200 OK".into(),
            json!({ "id": "job-1", "status": "running" }),
        ),
        ("200 OK".into(), json!({ "jobs": [{ "id": "job-1" }] })),
        ("200 OK".into(), json!({ "lines": ["ok"] })),
        ("200 OK".into(), json!({ "id": "job-1", "status": "done" })),
        (
            "200 OK".into(),
            json!({ "id": "job-1", "status": "canceled" }),
        ),
        (
            "200 OK".into(),
            json!({ "machines": [{ "name": "worker-1" }] }),
        ),
        (
            "401 Unauthorized".into(),
            json!({ "error": "unauthorized" }),
        ),
    ])
    .await;

    std::env::remove_var("HANZO_API_KEY_FILE");
    std::env::set_var("HANZO_API_BASE", &base);
    std::env::set_var("HANZO_API_KEY", "sk-jobs-test");
    std::env::set_var("HANZO_ORG", "acme");

    let registry = ToolRegistry::with_defaults();

    let submit = registry
        .execute(
            "jobs",
            json!({
                "action": "submit",
                "command": "echo hi",
                "machine": "worker-1",
                "role": "ci",
                "repo": "hanzoai/mcp",
                "branch": "main",
                "env": { "RUST_LOG": "info" },
                "namespace": "builds",
                "idempotency_key": "idem-1",
                "timeout_s": 300,
                "wait": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(submit.content["ok"], true);

    assert_eq!(
        registry
            .execute("jobs", json!({ "action": "status", "id": "job-1" }))
            .await
            .unwrap()
            .content["ok"],
        true
    );
    assert_eq!(
        registry
            .execute(
                "jobs",
                json!({ "action": "list", "status": "running", "limit": 5 })
            )
            .await
            .unwrap()
            .content["ok"],
        true
    );
    assert_eq!(
        registry
            .execute(
                "jobs",
                json!({ "action": "logs", "id": "job-1", "tail": 50 })
            )
            .await
            .unwrap()
            .content["ok"],
        true
    );
    assert_eq!(
        registry
            .execute(
                "jobs",
                json!({ "action": "wait", "id": "job-1", "timeout_s": 60 })
            )
            .await
            .unwrap()
            .content["ok"],
        true
    );
    assert_eq!(
        registry
            .execute(
                "jobs",
                json!({ "action": "cancel", "id": "job-1", "reason": "done" })
            )
            .await
            .unwrap()
            .content["ok"],
        true
    );
    assert_eq!(
        registry
            .execute("jobs", json!({ "action": "machines" }))
            .await
            .unwrap()
            .content["ok"],
        true
    );

    let signed_out = registry
        .execute("jobs", json!({ "action": "machines" }))
        .await
        .unwrap();
    assert_eq!(signed_out.content["ok"], false);
    assert_eq!(signed_out.content["error"]["code"], "SIGNED_OUT");

    let seen = served.await.expect("server");
    assert_eq!(seen.len(), 8);
    assert_eq!(seen[0].start, "POST /v1/jobs HTTP/1.1");
    assert_eq!(
        seen[0].headers.get("idempotency-key").map(String::as_str),
        Some("idem-1")
    );
    assert_eq!(
        seen[0].headers.get("x-org-id").map(String::as_str),
        Some("acme")
    );
    assert_eq!(seen[1].start, "GET /v1/jobs/job-1 HTTP/1.1");
    assert_eq!(
        seen[2].start,
        "GET /v1/jobs?status=running&limit=5 HTTP/1.1"
    );
    assert_eq!(seen[3].start, "GET /v1/jobs/job-1/logs?tail=50 HTTP/1.1");
    assert_eq!(seen[4].start, "POST /v1/jobs/job-1/wait HTTP/1.1");
    assert_eq!(seen[5].start, "POST /v1/jobs/job-1/cancel HTTP/1.1");
    assert_eq!(seen[6].start, "GET /v1/machines HTTP/1.1");
    assert_eq!(seen[7].start, "GET /v1/machines HTTP/1.1");
}
