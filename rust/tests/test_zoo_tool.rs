//! Async integration tests for the canonical `zoo` MCP tool (`/v1/zoo/*`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use hanzo_mcp::tools::{
    ZooTool, ZOO_ACTIONS, ZOO_DESCENDANT_RELATIONS, ZOO_GATE_STATUSES, ZOO_SPECIES,
};
use hanzo_mcp::{MCPTool, ToolRegistry, CANONICAL_TOOLS};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, OnceCell};

static ENV_LOCK: OnceCell<Mutex<()>> = OnceCell::const_new();

async fn env_guard() -> tokio::sync::MutexGuard<'static, ()> {
    ENV_LOCK
        .get_or_init(|| async { Mutex::new(()) })
        .await
        .lock()
        .await
}

#[derive(Debug, Clone)]
struct RecordedReq {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Option<Value>,
}

struct MockReply {
    status: u16,
    body: Value,
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> RecordedReq {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head = loop {
        let n = sock.read(&mut buf).await.expect("read");
        assert!(n > 0, "eof before headers");
        raw.extend_from_slice(&buf[..n]);
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };

    let text = String::from_utf8_lossy(&raw[..head]).to_string();
    let mut lines = text.lines();
    let start = lines.next().unwrap_or_default();
    let mut parts = start.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
        .collect();

    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while raw.len() < head + len {
        let n = sock.read(&mut buf).await.expect("read body");
        assert!(n > 0, "eof before body");
        raw.extend_from_slice(&buf[..n]);
    }
    let body = if len == 0 {
        None
    } else {
        Some(serde_json::from_slice(&raw[head..head + len]).expect("json body"))
    };

    RecordedReq {
        method,
        target,
        headers,
        body,
    }
}

async fn spawn_mock<F>(handler: F) -> (String, Arc<StdMutex<Vec<RecordedReq>>>)
where
    F: Fn(&RecordedReq) -> MockReply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let h = Arc::clone(&handler);
            let s = Arc::clone(&seen_clone);
            tokio::spawn(async move {
                let req = read_request(&mut sock).await;
                let reply = h(&req);
                s.lock().unwrap().push(req);
                let bytes = serde_json::to_vec(&reply.body).expect("encode");
                let reason = match reply.status {
                    200 => "OK",
                    401 => "Unauthorized",
                    429 => "Too Many Requests",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                let head = format!(
                    "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.status,
                    reason,
                    bytes.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&bytes).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    (base, seen)
}

#[test]
fn zoo_is_registered_in_canonical_22_tool_surface() {
    let registry = ToolRegistry::with_defaults();
    let defs = registry.get_definitions();
    assert_eq!(CANONICAL_TOOLS.len(), 22);
    assert_eq!(defs.len(), 22);
    assert!(CANONICAL_TOOLS.contains(&"zoo"));

    let def = defs
        .iter()
        .find(|d| d["name"] == "zoo")
        .expect("zoo advertised in tools/list");
    let actions: Vec<&str> = def["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(actions.as_slice(), ZOO_ACTIONS);
    assert_eq!(ZOO_ACTIONS.len(), 29);
    assert_eq!(ZOO_SPECIES.len(), 10);
    assert_eq!(ZOO_DESCENDANT_RELATIONS, &["finetune", "adapter", "merge", "quantized"]);
    assert_eq!(ZOO_GATE_STATUSES, &["pass", "fail", "running", "pending", "blocked"]);
    assert_eq!(def["inputSchema"]["required"], json!(["action"]));
}

#[tokio::test]
async fn zoo_executes_all_29_actions_against_mock_server() {
    let (base, seen) = spawn_mock(|req| MockReply {
        status: 200,
        body: json!({
            "method": req.method,
            "target": req.target,
            "received": req.body,
        }),
    })
    .await;

    let tool = ZooTool::with_endpoint(format!("{base}/v1"), Some("sk-rust-zoo".into()), None);

    // 1. overview
    let r = tool
        .execute(json!({ "action": "overview", "org": "hanzo", "include_private": true }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["target"], "/v1/zoo/overview?org=hanzo&include_private=true");

    // 2. families
    let r = tool
        .execute(json!({
            "action": "families",
            "species": "zen",
            "family": "zen",
            "q": "35b",
            "org": "hanzo",
            "include_private": false
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(
        r.content["data"]["target"],
        "/v1/zoo/families?species=zen&family=zen&q=35b&org=hanzo&include_private=false"
    );

    // 3. family (species alias)
    let r = tool
        .execute(json!({ "action": "family", "species": "kai", "org": "hanzo", "include_private": true }))
        .await
        .unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/kai?org=hanzo&include_private=true");

    // 4. generations + generation (top-level & family-scoped)
    let r = tool.execute(json!({ "action": "generations", "org": "hanzo", "include_private": true })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/generations?org=hanzo&include_private=true");
    let r = tool.execute(json!({ "action": "generation", "generation": "zen7", "org": "hanzo", "include_private": true })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/generations/zen7?org=hanzo&include_private=true");
    let r = tool.execute(json!({ "action": "generation", "family": "zen", "generation": "zen7", "org": "hanzo", "include_private": true })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/zen/generations/zen7?org=hanzo&include_private=true");

    // 5. update_generation (PUT, including optional fencing_token & holder)
    let r = tool
        .execute(json!({
            "action": "update_generation",
            "family": "zen",
            "generation": "zen7",
            "org": "hanzo",
            "holder": "agent-dgx-1",
            "fencing_token": 7,
            "stage": "gating",
            "summary": "BF16 master verified",
            "owner": "zen-team",
            "visibility": "public",
            "bf16_gates_passed": 12,
            "quant_gates_passed": 12,
            "gate_total": 12,
            "gate_program": "hanzo-gate",
            "sha256_verified": true,
            "blockers": [],
            "formats": ["bf16", "nvfp4", "mlx-4bit", "ptq1_0"],
            "links": { "hf": "https://huggingface.co/zenlm/zen7-35b-a3b" },
            "notes": "All checks green"
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "PUT");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/zen/generations/zen7");
    assert_eq!(r.content["data"]["received"]["holder"], "agent-dgx-1");
    assert_eq!(r.content["data"]["received"]["fencing_token"], 7);
    assert_eq!(r.content["data"]["received"]["bf16_gates_passed"], 12);
    assert_eq!(r.content["data"]["received"]["sha256_verified"], true);

    // 6. post_update (POST)
    let r = tool
        .execute(json!({
            "action": "post_update",
            "family": "zen",
            "generation": "zen7",
            "org": "hanzo",
            "kind": "gate",
            "title": "12/12 hanzo-gate PASS",
            "body": "Independent verification complete.",
            "metrics": { "propaganda_eval": 1.0 },
            "commit_sha": "abcdef123456",
            "receipt_url": "https://api.hanzo.ai/v1/research/artifacts/abc",
            "visibility": "internal"
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "POST");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/zen/generations/zen7/updates");
    assert_eq!(r.content["data"]["received"]["title"], "12/12 hanzo-gate PASS");

    // 6b. claim (POST)
    let r = tool
        .execute(json!({
            "action": "claim",
            "family": "zen",
            "generation": "zen7",
            "org": "hanzo",
            "holder": "agent-dgx-1",
            "work": "bf16-gate-eval",
            "node": "dgx",
            "job_id": "job_901",
            "ttl_seconds": 1800,
            "track": "weight_only",
            "force": false
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "POST");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/zen/generations/zen7/claim");
    assert_eq!(
        r.content["data"]["received"],
        json!({
            "org": "hanzo",
            "holder": "agent-dgx-1",
            "work": "bf16-gate-eval",
            "node": "dgx",
            "job_id": "job_901",
            "ttl_seconds": 1800,
            "track": "weight_only",
            "force": false
        })
    );

    // 6c. renew (POST)
    let r = tool
        .execute(json!({
            "action": "renew",
            "family": "zen",
            "generation": "zen7",
            "org": "hanzo",
            "holder": "agent-dgx-1",
            "fencing_token": 7,
            "ttl_seconds": 3600,
            "work": "bf16-gate-eval",
            "job_id": "job_901",
            "track": "weight_only"
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "POST");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/zen/generations/zen7/renew");
    assert_eq!(
        r.content["data"]["received"],
        json!({
            "org": "hanzo",
            "holder": "agent-dgx-1",
            "fencing_token": 7,
            "ttl_seconds": 3600,
            "work": "bf16-gate-eval",
            "job_id": "job_901",
            "track": "weight_only"
        })
    );

    // 6d. release (POST)
    let r = tool
        .execute(json!({
            "action": "release",
            "family": "zen",
            "generation": "zen7",
            "org": "hanzo",
            "holder": "agent-dgx-1",
            "fencing_token": 7,
            "track": "weight_only",
            "force": true
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "POST");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/zen/generations/zen7/release");
    assert_eq!(
        r.content["data"]["received"],
        json!({
            "org": "hanzo",
            "holder": "agent-dgx-1",
            "fencing_token": 7,
            "track": "weight_only",
            "force": true
        })
    );

    // 6e. release_index (GET)
    let r = tool
        .execute(json!({
            "action": "release_index",
            "species": "zen",
            "family": "zen",
            "status": "released",
            "confirmed": true,
            "org": "hanzo",
            "include_private": true
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "GET");
    assert_eq!(
        r.content["data"]["target"],
        "/v1/zoo/release-index?species=zen&family=zen&status=released&confirmed=true&org=hanzo&include_private=true"
    );

    // 6f. audit (POST)
    let r = tool
        .execute(json!({
            "action": "audit",
            "family": "zen",
            "generation": "zen7",
            "org": "hanzo",
            "artifact_key": "zen7-35b-a3b-nvfp4",
            "format": "nvfp4",
            "hf_repo": "zenlm/zen7-35b-a3b-nvfp4",
            "hf_revision": "abc123def",
            "weight_sha256": "deadbeef0123456789abcdef",
            "hf_sha256_match": true,
            "gate_program": "hanzo-gate",
            "gates_passed": 12,
            "gates_total": 12,
            "decode_tok_s": 148.5,
            "ttft_ms": 42.3,
            "peak_vram_gib": 19.25,
            "track": "weight_only",
            "checks": [{ "name": "identity", "passed": true }]
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "POST");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/zen/generations/zen7/audits");
    assert_eq!(
        r.content["data"]["received"],
        json!({
            "org": "hanzo",
            "artifact_key": "zen7-35b-a3b-nvfp4",
            "format": "nvfp4",
            "hf_repo": "zenlm/zen7-35b-a3b-nvfp4",
            "hf_revision": "abc123def",
            "weight_sha256": "deadbeef0123456789abcdef",
            "hf_sha256_match": true,
            "gate_program": "hanzo-gate",
            "gates_passed": 12,
            "gates_total": 12,
            "decode_tok_s": 148.5,
            "ttft_ms": 42.3,
            "peak_vram_gib": 19.25,
            "track": "weight_only",
            "checks": [{ "name": "identity", "passed": true }]
        })
    );

    // 6g. confirm (POST)
    let r = tool
        .execute(json!({
            "action": "confirm",
            "family": "zen",
            "generation": "zen7",
            "org": "hanzo",
            "artifact_key": "zen7-35b-a3b-nvfp4",
            "weight_sha256": "deadbeef0123456789abcdef",
            "confirmed": true,
            "note": "Verified paired BF16 + NVFP4 12/12 hanzo-gate"
        }))
        .await
        .unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "POST");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/families/zen/generations/zen7/confirm");
    assert_eq!(
        r.content["data"]["received"],
        json!({
            "org": "hanzo",
            "artifact_key": "zen7-35b-a3b-nvfp4",
            "weight_sha256": "deadbeef0123456789abcdef",
            "confirmed": true,
            "note": "Verified paired BF16 + NVFP4 12/12 hanzo-gate"
        })
    );

    // 7. updates
    let r = tool
        .execute(json!({
            "action": "updates",
            "species": "zen",
            "family": "zen",
            "generation": "zen7",
            "kind": "gate",
            "limit": 10,
            "org": "hanzo",
            "include_private": true
        }))
        .await
        .unwrap();
    assert_eq!(
        r.content["data"]["target"],
        "/v1/zoo/updates?species=zen&family=zen&generation=zen7&kind=gate&limit=10&org=hanzo&include_private=true"
    );

    // 8. models
    let r = tool
        .execute(json!({
            "action": "models",
            "family": "zen",
            "status": "released",
            "q": "nvfp4",
            "org": "hanzo",
            "include_private": false
        }))
        .await
        .unwrap();
    assert_eq!(
        r.content["data"]["target"],
        "/v1/zoo/models?family=zen&status=released&q=nvfp4&org=hanzo&include_private=false"
    );

    // 9. model + update_model + update_gate + specimen lineage
    let r = tool.execute(json!({ "action": "model", "id": "zen7-35b-a3b", "org": "hanzo", "include_private": true })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/models/zen7-35b-a3b?org=hanzo&include_private=true");

    let r = tool.execute(json!({
        "action": "update_model", "id": "zen7-35b-a3b:rc+1", "org": "hanzo", "status": "in_gate",
        "owner": "zen-release-bot", "eta": "2026-12-28", "blockers": [], "active_job_id": "gpu-job-zen7-cert",
        "hardware_class": "gb10-122gb", "notes": "BF16 and NVFP4 running one-gate", "summary": "Dual-format gating active"
    })).await.unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "POST");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/models/zen7-35b-a3b%3Arc%2B1/status");
    assert_eq!(r.content["data"]["received"]["status"], "in_gate");
    assert_eq!(r.content["data"]["received"]["active_job_id"], "gpu-job-zen7-cert");
    assert_eq!(r.content["data"]["received"]["blockers"], json!([]));

    let r = tool.execute(json!({
        "action": "update_gate", "id": "zen7-35b-a3b", "org": "hanzo", "format": "bf16",
        "label": "BF16 Master", "role": "master", "gate_binary": "one-gate",
        "checkpoint_sha256": "sha256:bf16master0001", "hardware_class": "gb10-122gb",
        "hf_repo": "zenlm/zen7-35b-a3b", "note": "G7 and G12 receipts attached",
        "gates": [
            { "gate": "g7", "status": "PASS", "score": 1.0, "receipt_ref": "sha256:rcpt-g7", "detail": "identity clean" },
            { "gate": "G12", "status": "pass", "receipt_ref": "sha256:rcpt-g12" }
        ]
    })).await.unwrap();
    assert_eq!(r.content["ok"], true);
    assert_eq!(r.content["data"]["method"], "POST");
    assert_eq!(r.content["data"]["target"], "/v1/zoo/models/zen7-35b-a3b/gates");
    assert_eq!(r.content["data"]["received"]["format"], "bf16");
    assert_eq!(r.content["data"]["received"]["gates"][0]["gate"], "G7");
    assert_eq!(r.content["data"]["received"]["gates"][0]["status"], "pass");
    assert!(r.content["data"]["received"].get("certified").is_none());

    let r = tool.execute(json!({ "action": "specimen", "id": "zen7-35b-a3b:bf16+v1", "org": "hanzo", "include_private": true })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1?org=hanzo&include_private=true");
    let r = tool.execute(json!({ "action": "specimen_ancestors", "id": "zen7-35b-a3b:bf16+v1", "org": "hanzo", "include_private": true })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1/ancestors?org=hanzo&include_private=true");
    let r = tool.execute(json!({ "action": "specimen_descendants", "id": "zen7-35b-a3b" })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/specimens/zen7-35b-a3b/descendants");
    for rel in ZOO_DESCENDANT_RELATIONS {
        let r = tool.execute(json!({ "action": "specimen_descendants", "id": "zen7-35b-a3b:bf16+v1", "relation": rel.to_ascii_uppercase(), "org": "hanzo", "include_private": true })).await.unwrap();
        assert_eq!(r.content["data"]["target"], format!("/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1/descendants?relation={rel}&org=hanzo&include_private=true"));
    }

    // 10. runs
    let r = tool
        .execute(json!({
            "action": "runs",
            "study": "zen7-qual",
            "system": "dgx",
            "benchmark": "hanzo-gate",
            "limit": 25,
            "cursor": "cur_1",
            "org": "hanzo",
            "include_private": true
        }))
        .await
        .unwrap();
    assert_eq!(
        r.content["data"]["target"],
        "/v1/zoo/runs?study=zen7-qual&system=dgx&benchmark=hanzo-gate&limit=25&cursor=cur_1&org=hanzo&include_private=true"
    );

    // 11. datasets
    let r = tool
        .execute(json!({ "action": "datasets", "org": "hanzo", "include_private": true }))
        .await
        .unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/datasets?org=hanzo&include_private=true");

    // 12. commons (list and by id)
    let r = tool.execute(json!({ "action": "commons" })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/commons");
    let r = tool.execute(json!({ "action": "commons", "id": "cm_1" })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/commons/cm_1");

    // 13. memory_banks (list and by id)
    let r = tool.execute(json!({ "action": "memory_banks" })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/memory-banks");
    let r = tool.execute(json!({ "action": "memory_banks", "id": "mb_1" })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/memory-banks/mb_1");

    // 14. federated
    let r = tool.execute(json!({ "action": "federated" })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/federated");

    // 15. chain
    let r = tool.execute(json!({ "action": "chain" })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/chain");

    // 16. health
    let r = tool.execute(json!({ "action": "health" })).await.unwrap();
    assert_eq!(r.content["data"]["target"], "/v1/zoo/health");

    // 17. dashboard_url (no HTTP request; canonical native ZAP /v1/zap + /v1/ws realtime discovery)
    let count_before = seen.lock().unwrap().len();
    let r = tool.execute(json!({ "action": "dashboard_url" })).await.unwrap();
    let ws_base = base.replacen("http://", "ws://", 1);
    assert_eq!(r.content["ok"], true);
    assert_eq!(
        r.content["data"],
        json!({
            "dashboard_url": format!("{base}/v1/zoo/dashboard"),
            "realtime": {
                "protocol": "zap",
                "endpoint": format!("{base}/v1/zap"),
                "ws_endpoint": format!("{ws_base}/v1/ws"),
                "subjects": {
                    "public": "t-hanzo-zoo.public",
                    "private": "t-hanzo-zoo.private",
                }
            }
        })
    );
    assert!(r.content["data"].get("stream_url").is_none());
    assert!(!r.content.to_string().contains("/v1/zoo/stream"));
    assert!(!tool.description().contains("/v1/zoo/stream"));
    assert!(!ZooTool::schema().to_string().contains("/v1/zoo/stream"));

    // Explicit HTTPS base + org produces wss:// and tenant-scoped ZAP subjects
    let https_tool = ZooTool::with_endpoint("https://api.hanzo.ai/v1", None, Some("zoo-ops".into()));
    let r_https = https_tool
        .execute(json!({ "action": "dashboard_url", "org": "zen-lab" }))
        .await
        .unwrap();
    assert_eq!(r_https.content["ok"], true);
    assert_eq!(
        r_https.content["data"],
        json!({
            "dashboard_url": "https://api.hanzo.ai/v1/zoo/dashboard",
            "realtime": {
                "protocol": "zap",
                "endpoint": "https://api.hanzo.ai/v1/zap",
                "ws_endpoint": "wss://api.hanzo.ai/v1/ws",
                "subjects": {
                    "public": "t-zen-lab-zoo.public",
                    "private": "t-zen-lab-zoo.private",
                }
            }
        })
    );

    // Default org fallback when explicit org is omitted
    let r_default_org = https_tool
        .execute(json!({ "action": "dashboard_url" }))
        .await
        .unwrap();
    assert_eq!(r_default_org.content["ok"], true);
    assert_eq!(
        r_default_org.content["data"]["realtime"]["subjects"],
        json!({
            "public": "t-zoo-ops-zoo.public",
            "private": "t-zoo-ops-zoo.private",
        })
    );
    assert_eq!(seen.lock().unwrap().len(), count_before);

    // Every HTTP call carried Bearer auth; first call carried X-Org-Id: hanzo
    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 35);
    assert_eq!(
        reqs[0].headers.get("authorization").map(String::as_str),
        Some("Bearer sk-rust-zoo")
    );
    assert_eq!(
        reqs[0].headers.get("x-org-id").map(String::as_str),
        Some("hanzo")
    );
}

#[tokio::test]
async fn zoo_enforces_auth_validation_and_error_envelopes() {
    let (base, seen) = spawn_mock(|req| {
        if req.target == "/v1/zoo/overview" {
            MockReply {
                status: 401,
                body: json!({ "error": { "message": "unauthorized" } }),
            }
        } else if req.target == "/v1/zoo/health" {
            MockReply {
                status: 500,
                body: json!({ "error": { "message": "zoo offline" } }),
            }
        } else if req.target.starts_with("/v1/zoo/release-index") {
            MockReply {
                status: 200,
                body: json!({ "items": [], "target": req.target }),
            }
        } else {
            MockReply {
                status: 429,
                body: json!({ "error": { "code": "plan_allowance_used", "message": "upgrade plan" } }),
            }
        }
    })
    .await;

    let unauth = ZooTool::with_endpoint(&base, None, None);

    // Unauthenticated writes and include_private fail closed locally
    for denied in [
        json!({ "action": "post_update", "family": "zen", "generation": "zen7", "title": "hi" }),
        json!({ "action": "claim", "family": "zen", "generation": "zen7", "holder": "a1" }),
        json!({ "action": "renew", "family": "zen", "generation": "zen7", "fencing_token": 1 }),
        json!({ "action": "release", "family": "zen", "generation": "zen7", "fencing_token": 1 }),
        json!({ "action": "audit", "family": "zen", "generation": "zen7", "artifact_key": "bf16", "weight_sha256": "abc" }),
        json!({ "action": "confirm", "family": "zen", "generation": "zen7", "artifact_key": "bf16", "weight_sha256": "abc" }),
        json!({ "action": "update_model", "id": "zen7-35b-a3b", "status": "in_gate" }),
        json!({ "action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "gates": [{ "gate": "G1", "status": "pass" }] }),
        json!({ "action": "specimen", "id": "zen7-35b-a3b", "include_private": true }),
        json!({ "action": "specimen_ancestors", "id": "zen7-35b-a3b", "include_private": true }),
        json!({ "action": "specimen_descendants", "id": "zen7-35b-a3b", "relation": "quantized", "include_private": true }),
        json!({ "action": "generations", "include_private": true }),
        json!({ "action": "release_index", "include_private": true }),
        json!({ "action": "overview", "include_private": true }),
    ] {
        let res = unauth.execute(denied).await.unwrap();
        assert_eq!(res.content["ok"], false);
        assert_eq!(res.content["error"]["code"], "NO_API_KEY");
    }

    // Validation rejects path traversal and invalid inputs before network
    for bad in [
        json!({ "action": "invalid_action" }),
        json!({ "action": "family", "family": "../secret" }),
        json!({ "action": "generation" }),
        json!({ "action": "generation", "family": "zen", "generation": "a/b" }),
        json!({ "action": "model" }),
        json!({ "action": "specimen" }),
        json!({ "action": "specimen", "id": "../secret" }),
        json!({ "action": "specimen_ancestors" }),
        json!({ "action": "specimen_ancestors", "id": "a/b" }),
        json!({ "action": "specimen_descendants" }),
        json!({ "action": "specimen_descendants", "id": "zen7-35b-a3b", "relation": "distilled" }),
        json!({ "action": "specimen_descendants", "id": "zen7-35b-a3b", "relation": 42 }),
        json!({ "action": "overview", "org": "bad org!" }),
        json!({ "action": "dashboard_url", "org": "bad org!" }),
        json!({ "action": "release_index", "confirmed": "maybe" }),
    ] {
        let r = unauth.execute(bad).await.unwrap();
        assert_eq!(r.content["ok"], false);
        assert_eq!(r.content["error"]["code"], "INVALID_ARGS");
    }
    assert_eq!(seen.lock().unwrap().len(), 0);

    // Authenticated validation checks reject missing/malformed lease & audit fields before network
    let auth_tool = ZooTool::with_endpoint(&base, Some("sk-val".into()), None);
    for bad in [
        json!({ "action": "update_generation", "family": "zen", "generation": "zen7", "holder": "a1", "fencing_token": 2 }),
        json!({ "action": "claim", "family": "zen", "generation": "zen7", "ttl_seconds": -5 }),
        json!({ "action": "renew", "family": "zen", "generation": "zen7" }),
        json!({ "action": "renew", "family": "zen", "generation": "zen7", "fencing_token": -1 }),
        json!({ "action": "release", "family": "zen", "generation": "zen7", "fencing_token": true }),
        json!({ "action": "audit", "family": "zen", "generation": "zen7", "weight_sha256": "abc" }),
        json!({ "action": "audit", "family": "zen", "generation": "zen7", "artifact_key": "bf16" }),
        json!({ "action": "audit", "family": "zen", "generation": "zen7", "artifact_key": "bf16", "weight_sha256": "abc", "decode_tok_s": -1.0 }),
        json!({ "action": "audit", "family": "zen", "generation": "zen7", "artifact_key": "bf16", "weight_sha256": "abc", "checks": "bad" }),
        json!({ "action": "confirm", "family": "zen", "generation": "zen7", "artifact_key": "bf16" }),
        json!({ "action": "confirm", "family": "zen", "generation": "zen7", "weight_sha256": "abc" }),
        json!({ "action": "update_model" }),
        json!({ "action": "update_model", "id": "zen7-35b-a3b" }),
        json!({ "action": "update_model", "id": "zen7-35b-a3b", "status": "certified", "certified": true }),
        json!({ "action": "update_gate" }),
        json!({ "action": "update_gate", "id": "zen7-35b-a3b", "gates": [{ "gate": "G1", "status": "pass" }] }),
        json!({ "action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "gates": [] }),
        json!({ "action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "gates": [{ "gate": "G13", "status": "pass" }] }),
        json!({ "action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "gates": [{ "gate": "G01", "status": "pass" }] }),
        json!({ "action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "gates": [{ "gate": "G1", "status": "certified" }] }),
        json!({ "action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "certified": true, "gates": [{ "gate": "G1", "status": "pass" }] }),
        json!({ "action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "gates": [{ "gate": "G1", "status": "pass", "certified": true }] }),
    ] {
        let r = auth_tool.execute(bad).await.unwrap();
        assert_eq!(r.content["ok"], false);
        assert_eq!(r.content["error"]["code"], "INVALID_ARGS");
    }
    assert_eq!(seen.lock().unwrap().len(), 0);

    // Public release_index works without auth
    let pub_idx = unauth
        .execute(json!({ "action": "release_index", "family": "zen", "confirmed": true }))
        .await
        .unwrap();
    assert_eq!(pub_idx.content["ok"], true);
    assert_eq!(pub_idx.content["data"]["target"], "/v1/zoo/release-index?family=zen&confirmed=true");

    // 401 -> SIGNED_OUT
    let r401 = unauth.execute(json!({ "action": "overview" })).await.unwrap();
    assert_eq!(r401.content["error"]["code"], "SIGNED_OUT");

    // 500 -> UPSTREAM with message
    let r500 = unauth.execute(json!({ "action": "health" })).await.unwrap();
    assert_eq!(r500.content["error"]["code"], "UPSTREAM");
    assert!(r500.content["error"]["message"]
        .as_str()
        .unwrap()
        .contains("500: zoo offline"));

    // 429 plan refusal -> structured ToolResult { success: false }
    let r429 = unauth.execute(json!({ "action": "chain" })).await.unwrap();
    assert!(!r429.success);
    assert_eq!(r429.content["error"]["code"], "plan_allowance_used");
}

#[tokio::test]
async fn zoo_dispatches_via_tool_registry_and_env_vars() {
    let _guard = env_guard().await;
    let (base, seen) = spawn_mock(|req| MockReply {
        status: 200,
        body: json!({ "species_count": 10, "path": req.target }),
    })
    .await;

    let keys = ["HANZO_API_BASE", "HANZO_API_URL", "HANZO_API_KEY", "HANZO_API_KEY_FILE", "HANZO_TOKEN", "HANZO_ORG"];
    let saved: Vec<(&str, Option<String>)> = keys.iter().map(|&k| (k, std::env::var(k).ok())).collect();
    for k in keys {
        std::env::remove_var(k);
    }
    std::env::set_var("HANZO_API_URL", &base);
    std::env::set_var("HANZO_TOKEN", "tok-env-zoo");
    std::env::set_var("HANZO_ORG", "hanzo-lab");

    let registry = ToolRegistry::with_defaults();
    let res = registry
        .execute("zoo", json!({ "action": "overview" }))
        .await
        .unwrap();
    let dash = registry
        .execute("zoo", json!({ "action": "dashboard_url" }))
        .await
        .unwrap();

    for (k, v) in saved {
        match v {
            Some(val) => std::env::set_var(k, val),
            None => std::env::remove_var(k),
        }
    }

    assert_eq!(res.content["ok"], true, "{}", res.content);
    assert_eq!(res.content["data"]["species_count"], 10);
    assert_eq!(dash.content["ok"], true, "{}", dash.content);
    assert_eq!(
        dash.content["data"]["realtime"]["subjects"],
        json!({
            "public": "t-hanzo-lab-zoo.public",
            "private": "t-hanzo-lab-zoo.private",
        })
    );
    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0].headers.get("authorization").map(String::as_str),
        Some("Bearer tok-env-zoo")
    );
    assert_eq!(
        reqs[0].headers.get("x-org-id").map(String::as_str),
        Some("hanzo-lab")
    );
}
