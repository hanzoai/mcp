use super::*;
use crate::hanzo_api::TURNS;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn call(args: Value) -> HanzoToolArgs {
    serde_json::from_value(args).unwrap()
}

fn tool(base: &str, key: Option<&str>, home: &std::path::Path) -> HanzoTool {
    HanzoTool {
        api: HanzoApi::with("https://api.hanzo.ai".into(), key.map(str::to_string), Some(home), Some(home)),
        base: base.to_string(),
        cache: Mutex::default(),
        broker_paths: None,
        broker_agent: None,
    }
}

/// A cloud that answers each request by its request line, and records them.
async fn cloud(replies: Vec<(&'static str, &'static str, &'static str)>) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = sock.read(&mut buf).await.unwrap();
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                        .unwrap_or(0);
                    if body.len() >= len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&raw).to_string();
            let (status, body) = replies
                .iter()
                .find(|(line, _, _)| req.starts_with(line))
                .map(|(_, s, b)| (*s, *b))
                .unwrap_or(("404 Not Found", "{}"));
            log.lock().unwrap().push(req);
            let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            sock.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (base, seen)
}

const KMS: &str = r#"{"name":"kms","operations":[{"operationId":"kms.list","verb":"list","kind":"unary","does":"List","method":"GET","href":"/v1/kms"},{"operationId":"kms.rotate","verb":"rotate","kind":"job","method":"POST","href":"/v1/kms/{id}"}]}"#;

#[tokio::test]
async fn list_and_describe_read_the_cloud() {
    let (base, _) = cloud(vec![
        ("GET /v1 ", "200 OK", r#"{"capabilities":[{"name":"kms","description":"Secrets"}]}"#),
        ("GET /v1/kms?verb=list ", "200 OK", r#"{"verb":"list","in":{"type":"object"},"out":{}}"#),
        ("GET /v1/kms ", "200 OK", KMS),
    ])
    .await;
    let home = tempfile::tempdir().unwrap();
    let t = tool(&base, Some("sk-k"), home.path());

    let r = t.execute(call(json!({ "action": "list" }))).await.unwrap();
    assert_eq!(r.content[0], json!({ "svc": "kms", "does": "Secrets" }), "{}", r.content);
    let r = t.execute(call(json!({ "action": "describe", "svc": "kms" }))).await.unwrap();
    assert_eq!(r.content[1]["kind"], "job", "{}", r.content);
    let r = t.execute(call(json!({ "action": "describe", "svc": "kms", "verb": "list" }))).await.unwrap();
    assert_eq!(r.content["in"]["type"], "object", "{}", r.content);
}

#[tokio::test]
async fn a_job_returns_its_id_and_an_unlisted_verb_is_refused() {
    let (base, seen) = cloud(vec![
        ("GET /v1/kms ", "200 OK", KMS),
        ("POST /v1/mcp ", "200 OK", r#"{"result":{"content":[{"type":"text","text":"{\"id\":\"j1\",\"state\":\"queued\"}"}]}}"#),
    ])
    .await;
    let home = tempfile::tempdir().unwrap();
    let t = tool(&base, Some("sk-k"), home.path());

    let r = t.execute(call(json!({ "action": "call", "svc": "kms", "verb": "rotate", "args": { "id": "a" } }))).await.unwrap();
    assert_eq!(r.content, json!({ "id": "j1" }));
    let r = t.execute(call(json!({ "action": "call", "svc": "kms", "verb": "post_iam_users" }))).await.unwrap();
    assert_eq!((r.success, r.content["code"].as_str()), (false, Some("NOT_FOUND")));
    assert_eq!(seen.lock().unwrap().iter().filter(|r| r.starts_with("POST /v1/mcp")).count(), 1);
}

#[tokio::test]
async fn a_retired_prefix_is_gone() {
    let (base, _) = cloud(vec![("GET /v1/vault ", "410 Gone", r#"{"message":"gone"}"#)]).await;
    let home = tempfile::tempdir().unwrap();
    let r = tool(&base, Some("sk-k"), home.path())
        .execute(call(json!({ "action": "describe", "svc": "vault" })))
        .await
        .unwrap();
    assert_eq!(r.content, json!({ "code": "GONE", "why": "gone" }));
}

#[test]
fn an_address_stays_on_the_cloud() {
    let mut input = Map::new();
    input.insert("id".into(), json!("a/../b?c"));
    assert_eq!(address("/v1/kms/{id}", &mut input).unwrap(), "/v1/kms/a%2F..%2Fb%3Fc");
    for href in ["https://evil.test/v1/x", "//evil.test/x", "/v1//evil.test", "/v1/a/../b", "/v1/x?y", "/admin"] {
        assert!(address(href, &mut Map::new()).is_err(), "{href}");
    }
    let mut dots = Map::new();
    dots.insert("id".into(), json!(".."));
    assert!(address("/v1/kms/{id}", &mut dots).is_err());
}

#[tokio::test]
async fn identity_is_an_iam_verb() {
    let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    let home = tempfile::tempdir().unwrap();
    let r = tool("http://127.0.0.1:1", Some("sk-secretvalue"), home.path())
        .execute(call(json!({ "action": "call", "svc": "iam", "verb": "whoami" })))
        .await
        .unwrap();
    assert_eq!(r.content["key"], "sk-…");
    assert!(!r.content.to_string().contains("secretvalue"));
    assert!(serde_json::from_value::<HanzoToolArgs>(json!({ "resource": "auth" })).is_err());
}
