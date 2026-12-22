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

const DEV_A: &str = "dev_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DEV_B: &str = "dev_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SRC_C: &str = "src_cccccccccccccccccccccccccccccccc";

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

#[path = "research/activities.rs"]
mod activities;
#[path = "research/dispatch.rs"]
mod dispatch;
#[path = "research/pages.rs"]
mod pages;
#[path = "research/requests.rs"]
mod requests;
