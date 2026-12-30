//! Fallback REST helpers for Cloud `task` / `tracker` reads when the
//! Hanzo Git / Factory bridge is unavailable (`503 forge unavailable`,
//! missing org namespace, or unseated principal).
//!
//! `GET /v1/task/issues` reads the org's local task index directly and
//! `GET /v1/git/repos` reads the org's Hanzo Git / Factory repositories
//! under the caller's own IAM bearer without requiring the machine token.
//! When `/v1/mcp` (`task`) or `/v1/task/projects*` fails with a
//! forge-unavailable refusal, these helpers synthesize the same `boardView` /
//! `issueView` wire shapes from those live endpoints instead of failing closed.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::time::Duration;

use crate::hanzo_api;

const FALLBACK_TIMEOUT: Duration = Duration::from_secs(30);

/// Returns true when an upstream error indicates Hanzo Git / Factory
/// unavailability or an unconfigured org/principal mapping on the bridge.
///
/// Explicitly does NOT match auth failures (`signed out`), bad arguments,
/// or explicit per-account ACL refusals.
pub(crate) fn is_forge_unavailable(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    [
        "forge unavailable",
        "factory unavailable",
        "forge read failed",
        "factory read failed",
        "the forge did not answer",
        "the factory did not answer",
        "no forge identity",
        "no factory identity",
        "no namespace on the forge",
        "no namespace on the factory",
        "code workspace could not be read",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Normalize a fleet/API base URL into an HTTP(S) base URL with no trailing
/// slash or `/v1` suffix.
fn http_base(base: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    let rest = if let Some(after) = trimmed
        .strip_prefix("zap+pq://")
        .or_else(|| trimmed.strip_prefix("ZAP+PQ://"))
    {
        format!("https://{after}")
    } else {
        trimmed.to_string()
    };
    rest.strip_suffix("/v1")
        .map(str::to_string)
        .unwrap_or(rest)
}

enum RestOutcome {
    Ok(Value),
    SignedOut,
    Unavailable,
}

async fn rest_get(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    query: &[(&str, String)],
    token: &str,
    org: Option<&str>,
) -> RestOutcome {
    let url = format!("{}{}", http_base(base), path);
    let mut req = client.get(&url).timeout(FALLBACK_TIMEOUT).bearer_auth(token);
    if !query.is_empty() {
        req = req.query(query);
    }
    if let Some(o) = org.map(str::trim).filter(|o| !o.is_empty()) {
        req = req.header("X-Org-Id", o);
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(_) => return RestOutcome::Unavailable,
    };
    let status = resp.status().as_u16();
    if status == 401 {
        return RestOutcome::SignedOut;
    }
    if !(200..300).contains(&status) {
        return RestOutcome::Unavailable;
    }
    match resp.text().await {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) => RestOutcome::Ok(v),
            Err(_) => RestOutcome::Unavailable,
        },
        Err(_) => RestOutcome::Unavailable,
    }
}

fn default_org(token: &str, org: Option<&str>) -> String {
    org.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            hanzo_api::claims(token)
                .and_then(|c| c["owner"].as_str().map(str::to_string))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default()
}

fn parse_unix(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) if !s.trim().is_empty() => chrono::DateTime::parse_from_rfc3339(s.trim())
            .map(|dt| dt.timestamp())
            .unwrap_or(0),
        _ => 0,
    }
}

fn pstr(m: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(v) = m.get(*k) {
            match v {
                Value::String(s) if !s.trim().is_empty() => return Some(s.trim().to_string()),
                Value::Number(n) => return Some(n.to_string()),
                _ => {}
            }
        }
    }
    None
}

fn pi64(m: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    for k in keys {
        if let Some(v) = m.get(*k) {
            match v {
                Value::Number(n) => {
                    if let Some(i) = n.as_i64() {
                        return Some(i);
                    }
                }
                Value::String(s) => {
                    if let Ok(i) = s.trim().parse::<i64>() {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Assemble the org's boards (`boardView[]`) from `/v1/task/issues` and
/// `/v1/git/repos`.
///
/// - `Err(SIGNED_OUT_TEXT)` if either endpoint answers 401.
/// - `Ok(None)` if neither fallback endpoint succeeded (caller keeps original error).
/// - `Ok(Some(boards))` sorted by `key` when at least one endpoint answered 2xx.
pub(crate) async fn list_projects(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    org: Option<&str>,
) -> std::result::Result<Option<Vec<Value>>, String> {
    let limit_q = [("limit", "200".to_string())];
    let (issues_res, repos_res) = tokio::join!(
        rest_get(client, base, "/v1/task/issues", &limit_q, token, org),
        rest_get(client, base, "/v1/git/repos", &limit_q, token, org),
    );

    if matches!(issues_res, RestOutcome::SignedOut) || matches!(repos_res, RestOutcome::SignedOut) {
        return Err(hanzo_api::SIGNED_OUT_TEXT.to_string());
    }

    let issues_val = match issues_res {
        RestOutcome::Ok(v) => Some(v),
        _ => None,
    };
    let repos_val = match repos_res {
        RestOutcome::Ok(v) => Some(v),
        _ => None,
    };

    if issues_val.is_none() && repos_val.is_none() {
        return Ok(None);
    }

    let fallback_org = default_org(token, org);
    let mut seen: HashSet<String> = HashSet::new();
    let mut boards: Vec<Value> = Vec::new();

    // 1. Local task index boards discovered from `/v1/task/issues`.
    if let Some(ref v) = issues_val {
        if let Some(items) = v.get("issues").and_then(Value::as_array) {
            for item in items {
                let Some(key) = item
                    .get("project")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if seen.insert(key.to_ascii_lowercase()) {
                    boards.push(json!({
                        "id": format!("index:{key}"),
                        "org": fallback_org,
                        "key": key,
                        "name": key,
                        "createdAt": 0,
                        "updatedAt": 0,
                    }));
                }
            }
        }
    }

    // 2. Hanzo Git / Factory repositories from `/v1/git/repos`.
    if let Some(ref v) = repos_val {
        let arr = v
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| v.as_array());
        if let Some(repos) = arr {
            for repo in repos {
                let Some(name) = repo
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !seen.insert(name.to_ascii_lowercase()) {
                    continue;
                }
                let repo_org = repo
                    .get("org")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&fallback_org);
                let id = if repo_org.is_empty() {
                    repo.get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name)
                        .to_string()
                } else {
                    format!("{repo_org}/{name}")
                };
                let mut obj = Map::new();
                obj.insert("id".into(), json!(id));
                obj.insert("org".into(), json!(repo_org));
                obj.insert("key".into(), json!(name));
                obj.insert("name".into(), json!(name));
                if let Some(desc) = repo
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    obj.insert("description".into(), json!(desc));
                }
                obj.insert("createdAt".into(), json!(parse_unix(repo.get("createdAt"))));
                obj.insert("updatedAt".into(), json!(parse_unix(repo.get("updatedAt"))));
                boards.push(Value::Object(obj));
            }
        }
    }

    boards.sort_by(|a, b| {
        let ka = a.get("key").and_then(Value::as_str).unwrap_or("");
        let kb = b.get("key").and_then(Value::as_str).unwrap_or("");
        ka.cmp(kb)
    });

    Ok(Some(boards))
}

/// Look up a single board by key (case-insensitive) via the fallback sources.
pub(crate) async fn get_project(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    org: Option<&str>,
    key: &str,
) -> std::result::Result<Option<std::result::Result<Value, String>>, String> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(Some(Err("project key required".into())));
    }
    let Some(boards) = list_projects(client, base, token, org).await? else {
        return Ok(None);
    };
    if let Some(found) = boards.into_iter().find(|b| {
        b.get("key")
            .and_then(Value::as_str)
            .is_some_and(|k| k.eq_ignore_ascii_case(key))
    }) {
        Ok(Some(Ok(found)))
    } else {
        Ok(Some(Err("no such project".into())))
    }
}

/// Project an `/v1/task/issues` hit into the `issueView` wire shape returned by
/// `/v1/task/board` and `/v1/task/projects/{key}/issues`.
fn hit_to_issue_view(hit: &Value) -> Value {
    let project = hit.get("project").and_then(Value::as_str).unwrap_or("");
    let number = hit.get("number").and_then(Value::as_i64).unwrap_or(0);
    let identifier = format!("{project}#{number}");
    let mut obj = Map::new();
    obj.insert("id".into(), json!(format!("index:{identifier}")));
    obj.insert("identifier".into(), json!(identifier));
    obj.insert("projectKey".into(), json!(project));
    obj.insert("number".into(), json!(number));
    obj.insert(
        "kind".into(),
        json!(hit.get("kind").and_then(Value::as_str).unwrap_or("issue")),
    );
    obj.insert(
        "source".into(),
        json!(hit.get("source").and_then(Value::as_str).unwrap_or("agent")),
    );
    if let Some(repo) = hit
        .get("repo")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        obj.insert("repo".into(), json!(repo));
    }
    obj.insert(
        "title".into(),
        json!(hit.get("title").and_then(Value::as_str).unwrap_or("")),
    );
    obj.insert(
        "status".into(),
        json!(hit.get("status").and_then(Value::as_str).unwrap_or("backlog")),
    );
    obj.insert(
        "priority".into(),
        json!(hit.get("priority").and_then(Value::as_str).unwrap_or("none")),
    );
    obj.insert(
        "assignee".into(),
        json!(hit.get("assignee").and_then(Value::as_str).unwrap_or("")),
    );
    obj.insert("labels".into(), json!([]));
    if let Some(url) = hit
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        obj.insert("url".into(), json!(url));
    }
    obj.insert("createdAt".into(), json!(0));
    obj.insert("updatedAt".into(), json!(0));
    Value::Object(obj)
}

/// List issues (`issueView[]`) from `/v1/task/issues`, optionally narrowed by
/// board `key` and standard filters (`status`, `kind`, `source`, `repo`).
pub(crate) async fn list_issues(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    org: Option<&str>,
    params: &Map<String, Value>,
) -> std::result::Result<Option<Vec<Value>>, String> {
    let limit = pi64(params, &["limit"]).unwrap_or(200).clamp(1, 200);
    let mut query: Vec<(&str, String)> = vec![("limit", limit.to_string())];
    for field in ["status", "kind", "source", "repo"] {
        if let Some(v) = pstr(params, &[field]) {
            query.push((field, v));
        }
    }
    let body = match rest_get(client, base, "/v1/task/issues", &query, token, org).await {
        RestOutcome::Ok(v) => v,
        RestOutcome::SignedOut => return Err(hanzo_api::SIGNED_OUT_TEXT.to_string()),
        RestOutcome::Unavailable => return Ok(None),
    };

    let key_filter = pstr(params, &["key", "project"]);
    let scheduled = params
        .get("scheduled")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut out = Vec::new();
    if let Some(items) = body.get("issues").and_then(Value::as_array) {
        for hit in items {
            if let Some(ref k) = key_filter {
                let proj = hit.get("project").and_then(Value::as_str).unwrap_or("");
                let repo = hit.get("repo").and_then(Value::as_str).unwrap_or("");
                if !proj.eq_ignore_ascii_case(k) && !repo.eq_ignore_ascii_case(k) {
                    continue;
                }
            }
            if scheduled {
                continue;
            }
            out.push(hit_to_issue_view(hit));
        }
    }
    Ok(Some(out))
}

/// Look up one issue by board key and number from `/v1/task/issues`.
pub(crate) async fn get_issue(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    org: Option<&str>,
    key: &str,
    num: i64,
) -> std::result::Result<Option<std::result::Result<Value, String>>, String> {
    if num <= 0 {
        return Ok(Some(Err("bad issue number".into())));
    }
    let mut params = Map::new();
    params.insert("key".into(), json!(key));
    let Some(issues) = list_issues(client, base, token, org, &params).await? else {
        return Ok(None);
    };
    if let Some(found) = issues
        .into_iter()
        .find(|i| i.get("number").and_then(Value::as_i64) == Some(num))
    {
        Ok(Some(Ok(found)))
    } else {
        Ok(Some(Err("no such issue".into())))
    }
}

fn wrap_mcp_content(payload: &Value) -> Value {
    let text = serde_json::to_string(payload).unwrap_or_else(|_| "[]".into());
    json!({
        "content": [{ "type": "text", "text": text }]
    })
}

/// Fallback dispatcher for `hanzo(resource="task", action=...)` when `/v1/mcp`
/// refuses with a Hanzo Git / Factory unavailability error.
///
/// Returns `None` when the action has no safe read-only fallback or when all
/// fallback endpoints are also unavailable (so the caller preserves the
/// original upstream refusal).
pub(crate) async fn fallback_fleet_task(
    client: &reqwest::Client,
    base: &str,
    action: &str,
    input: &Map<String, Value>,
    token: &str,
    org: Option<&str>,
) -> Option<std::result::Result<Value, String>> {
    match action {
        "get_task_projects" => match list_projects(client, base, token, org).await {
            Ok(Some(boards)) => Some(Ok(wrap_mcp_content(&Value::Array(boards)))),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        },
        "get_task_projects_by_key" => {
            let key = pstr(input, &["key", "id", "project"])?;
            match get_project(client, base, token, org, &key).await {
                Ok(Some(Ok(board))) => Some(Ok(wrap_mcp_content(&board))),
                Ok(Some(Err(e))) => Some(Err(e)),
                Ok(None) => None,
                Err(e) => Some(Err(e)),
            }
        }
        "get_task_board" | "get_task_projects_by_key_issues" => {
            match list_issues(client, base, token, org, input).await {
                Ok(Some(issues)) => Some(Ok(wrap_mcp_content(&Value::Array(issues)))),
                Ok(None) => None,
                Err(e) => Some(Err(e)),
            }
        }
        "get_task_projects_by_key_issues_by_num" => {
            let key = pstr(input, &["key", "project"])?;
            let num = pi64(input, &["num", "number", "id"])?;
            match get_issue(client, base, token, org, &key, num).await {
                Ok(Some(Ok(issue))) => Some(Ok(wrap_mcp_content(&issue))),
                Ok(Some(Err(e))) => Some(Err(e)),
                Ok(None) => None,
                Err(e) => Some(Err(e)),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn serve_routes(
        routes: Vec<(&'static str, &'static str, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let expected = routes.len();
        let handle = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..expected {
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
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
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
                let first_line = req.lines().next().unwrap_or("").to_string();
                seen.push(req.clone());
                let (_, status, body) = routes
                    .iter()
                    .find(|(prefix, _, _)| first_line.starts_with(prefix))
                    .copied()
                    .unwrap_or(("", "404 Not Found", r#"{"error":"not found"}"#));
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });
        (base, handle)
    }

    #[test]
    fn recognizes_forge_unavailable_refusals_and_ignores_other_errors() {
        assert!(is_forge_unavailable("forge unavailable"));
        assert!(is_forge_unavailable("Factory unavailable"));
        assert!(is_forge_unavailable("503: forge unavailable"));
        assert!(is_forge_unavailable("forge read failed"));
        assert!(is_forge_unavailable("Factory read failed"));
        assert!(is_forge_unavailable("the forge did not answer within 30s"));
        assert!(is_forge_unavailable("the Factory did not answer within 30s"));
        assert!(is_forge_unavailable(
            "no forge identity for this principal yet; open Codebase, Projects or Issues in Hanzo Dev to set it up"
        ));
        assert!(is_forge_unavailable(
            "no Factory identity for this principal yet; open Codebase, Projects or Issues in Hanzo Dev to set it up"
        ));
        assert!(is_forge_unavailable("this org has no namespace on the forge yet"));
        assert!(is_forge_unavailable("this org has no namespace on the Factory yet"));

        assert!(!is_forge_unavailable("signed out — sign in: run `hanzo auth login`"));
        assert!(!is_forge_unavailable("the forge refused this account"));
        assert!(!is_forge_unavailable("the Factory refused this account"));
        assert!(!is_forge_unavailable("unknown status"));
        assert!(!is_forge_unavailable("no such project"));
    }

    #[test]
    fn http_base_normalizes_zap_pq_and_v1_suffix() {
        assert_eq!(http_base("https://api.hanzo.ai/"), "https://api.hanzo.ai");
        assert_eq!(http_base("https://api.hanzo.ai/v1"), "https://api.hanzo.ai");
        assert_eq!(http_base("zap+pq://api.hanzo.ai"), "https://api.hanzo.ai");
    }

    #[tokio::test]
    async fn list_projects_merges_task_index_and_git_repos_sorted_and_deduped() {
        let (base, seen) = serve_routes(vec![
            (
                "GET /v1/task/issues?",
                "200 OK",
                r#"{"issues":[{"project":"HCC","number":1,"kind":"epic","source":"team","repo":"","title":"Track 0","status":"done","priority":"urgent","assignee":"neo","url":""},{"project":"AGT","number":2,"kind":"issue","source":"git","repo":"cli","title":"Audit","status":"todo","priority":"none","assignee":"hanzo","url":""},{"project":"HCC","number":3,"kind":"issue","source":"team","repo":"","title":"Track 1","status":"todo","priority":"high","assignee":"","url":""}],"count":3}"#,
            ),
            (
                "GET /v1/git/repos?",
                "200 OK",
                r#"{"data":[{"id":"repo_1","org":"hanzo","name":"mcp","description":"MCP server","createdAt":"2026-12-25T16:01:25Z","updatedAt":"2026-12-25T16:01:25Z"},{"id":"repo_2","org":"hanzo","name":"hcc","createdAt":"2026-12-25T16:01:25Z","updatedAt":"2026-12-25T16:01:25Z"},{"id":"repo_3","org":"hanzo","name":"cloud"}]}"#,
            ),
        ])
        .await;

        let client = reqwest::Client::new();
        let boards = list_projects(&client, &base, "tok-test", Some("hanzo"))
            .await
            .unwrap()
            .expect("expected fallback boards");
        let keys: Vec<&str> = boards.iter().filter_map(|b| b["key"].as_str()).collect();
        // Sorted ascending, and case-insensitive dedup keeps index board HCC over repo hcc.
        assert_eq!(keys, vec!["AGT", "HCC", "cloud", "mcp"]);
        let mcp = boards.iter().find(|b| b["key"] == "mcp").unwrap();
        assert_eq!(mcp["id"], "hanzo/mcp");
        assert_eq!(mcp["description"], "MCP server");
        assert!(mcp["createdAt"].as_i64().unwrap() > 0);

        let reqs = seen.await.unwrap();
        assert_eq!(reqs.len(), 2);
        for req in &reqs {
            let lower = req.to_lowercase();
            assert!(lower.contains("authorization: bearer tok-test"), "{req}");
            assert!(lower.contains("x-org-id: hanzo"), "{req}");
        }
    }

    #[tokio::test]
    async fn list_projects_succeeds_when_only_task_issues_is_available() {
        let (base, _seen) = serve_routes(vec![
            (
                "GET /v1/task/issues?",
                "200 OK",
                r#"{"issues":[{"project":"ENG","number":1,"title":"Fix"}],"count":1}"#,
            ),
            ("GET /v1/git/repos?", "503 Service Unavailable", r#"{"error":"down"}"#),
        ])
        .await;

        let client = reqwest::Client::new();
        let boards = list_projects(&client, &base, "tok-test", Some("hanzo"))
            .await
            .unwrap()
            .expect("expected partial fallback boards");
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0]["key"], "ENG");
    }

    #[tokio::test]
    async fn list_projects_returns_none_when_all_fallbacks_fail() {
        let (base, _seen) = serve_routes(vec![
            ("GET /v1/task/issues?", "503 Service Unavailable", r#"{"error":"down"}"#),
            ("GET /v1/git/repos?", "503 Service Unavailable", r#"{"error":"down"}"#),
        ])
        .await;

        let client = reqwest::Client::new();
        let boards = list_projects(&client, &base, "tok-test", None).await.unwrap();
        assert!(boards.is_none());
    }

    #[tokio::test]
    async fn list_projects_propagates_401_as_signed_out() {
        let (base, _seen) = serve_routes(vec![
            ("GET /v1/task/issues?", "401 Unauthorized", r#"{"error":"unauthorized"}"#),
            ("GET /v1/git/repos?", "200 OK", r#"{"data":[]}"#),
        ])
        .await;

        let client = reqwest::Client::new();
        let err = list_projects(&client, &base, "tok-dead", None)
            .await
            .unwrap_err();
        assert_eq!(err, hanzo_api::SIGNED_OUT_TEXT);
    }

    #[tokio::test]
    async fn fallback_fleet_task_handles_board_and_single_issue() {
        let (base, _seen) = serve_routes(vec![
            (
                "GET /v1/task/issues?",
                "200 OK",
                r#"{"issues":[{"project":"HCC","number":4,"kind":"issue","source":"team","repo":"cloud","title":"Unify","status":"in_progress","priority":"high","assignee":"z","url":""},{"project":"AGT","number":1,"kind":"issue","source":"git","repo":"cli","title":"Audit","status":"todo","priority":"none","assignee":"hanzo","url":""}],"count":2}"#,
            ),
            (
                "GET /v1/task/issues?",
                "200 OK",
                r#"{"issues":[{"project":"HCC","number":4,"kind":"issue","source":"team","repo":"cloud","title":"Unify","status":"in_progress","priority":"high","assignee":"z","url":""}],"count":1}"#,
            ),
        ])
        .await;

        let client = reqwest::Client::new();
        let mut input = Map::new();
        input.insert("key".into(), json!("hcc"));
        let res = fallback_fleet_task(
            &client,
            &base,
            "get_task_projects_by_key_issues",
            &input,
            "tok",
            Some("hanzo"),
        )
        .await
        .expect("fallback result")
        .expect("ok result");
        let text = res["content"][0]["text"].as_str().unwrap();
        let issues: Vec<Value> = serde_json::from_str(text).unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["identifier"], "HCC#4");
        assert_eq!(issues[0]["projectKey"], "HCC");

        input.insert("num".into(), json!(4));
        let single = fallback_fleet_task(
            &client,
            &base,
            "get_task_projects_by_key_issues_by_num",
            &input,
            "tok",
            Some("hanzo"),
        )
        .await
        .expect("fallback single")
        .expect("ok single");
        let issue: Value = serde_json::from_str(single["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(issue["title"], "Unify");
        assert_eq!(issue["number"], 4);
    }
}
