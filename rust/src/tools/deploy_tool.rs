//! Native Hanzo CD / Deploy REST tool (`deploy` / `cd`, HIP-0300).
//!
//! Calls `/v1/deploy/*` (and `/v1/platform/apps/{app}/diff`) directly over HTTP
//! against `HANZO_API_URL` (default `https://api.hanzo.ai`) using the caller's
//! IAM bearer (`as` / active login / `HANZO_API_KEY`) and optional `X-Org-Id`.
//!
//! Direct REST avoids the ingress-closed `POST /v1/mcp` door and exposes the
//! full production CD surface (including operator endpoints `gitops`, `sync`,
//! `rollback`, `reconcile`, and `diff`) under the backend's own SuperAdmin and
//! tenant scope gates.

use anyhow::Result;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::time::Duration;

use super::{envelope_err, envelope_ok};
use crate::hanzo_api::{self, HanzoApi};

/// Canonical actions exposed by `hanzo(resource="deploy" | "cd")`.
pub const DEPLOY_ACTIONS: &[&str] = &[
    "health",
    "status",
    "gitops",
    "live",
    "release",
    "list",
    "get",
    "tree",
    "syncwindows",
    "revision_metadata",
    "clusters",
    "projects",
    "diff",
    "sync",
    "rollback",
    "reconcile",
];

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

/// DNS-1123 label check matching cloud's `appNameRE`.
pub(crate) fn validate_app_name(raw: &str) -> std::result::Result<&str, String> {
    let name = raw.trim();
    if name.is_empty() || name.len() > 63 {
        return Err("application name must be 1..=63 characters (DNS-1123 label)".into());
    }
    let bytes = name.as_bytes();
    let edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !edge(bytes[0]) || !edge(bytes[bytes.len() - 1]) {
        return Err(format!("invalid application name `{name}`: must start/end with [a-z0-9]"));
    }
    if !bytes.iter().all(|&b| edge(b) || b == b'-') {
        return Err(format!("invalid application name `{name}`: only [a-z0-9-] allowed"));
    }
    Ok(name)
}

pub(crate) fn validate_revision(raw: &str) -> std::result::Result<&str, String> {
    let rev = raw.trim();
    if rev.is_empty() || rev.len() > 128 {
        return Err("revision must be 1..=128 characters".into());
    }
    if rev.contains('/')
        || rev.contains('\\')
        || rev.contains("..")
        || rev.contains('?')
        || rev.contains('#')
        || rev.chars().any(char::is_whitespace)
    {
        return Err(format!("invalid revision `{rev}`"));
    }
    Ok(rev)
}

/// Normalize short verbs and OpenAPI operationIds into one canonical action.
fn canonical_action(raw: &str) -> String {
    let norm = raw.trim().to_ascii_lowercase().replace('-', "_");
    match norm.as_str() {
        "get_deploy_health" => "health".into(),
        "get_deploy_gitops" => "gitops".into(),
        "get_deploy_live" => "live".into(),
        "get_deploy_release" => "release".into(),
        "applications" | "apps" | "get_deploy_applications" => "list".into(),
        "application" | "app" | "get_deploy_applications_by_name" => "get".into(),
        "resource_tree" | "get_deploy_applications_by_name_resource_tree" => "tree".into(),
        "sync_windows" | "get_deploy_applications_by_name_syncwindows" => "syncwindows".into(),
        "get_deploy_applications_by_name_revisions_by_revision_metadata" => "revision_metadata".into(),
        "get_deploy_clusters" => "clusters".into(),
        "get_deploy_projects" => "projects".into(),
        "get_platform_apps_by_app_diff" => "diff".into(),
        "post_deploy_applications_by_name_sync" => "sync".into(),
        "post_deploy_reconcile" => "reconcile".into(),
        other => other.to_string(),
    }
}

async fn send_rest(
    client: &reqwest::Client,
    base: &str,
    method: Method,
    path: &str,
    query: &[(&str, String)],
    body: Option<Value>,
    token: Option<&str>,
    org: Option<&str>,
    timeout: Duration,
) -> std::result::Result<Value, (String, String)> {
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    let mut req = client.request(method, &url).timeout(timeout);
    if !query.is_empty() {
        req = req.query(query);
    }
    if let Some(tok) = token {
        req = req.bearer_auth(tok);
    }
    if let Some(o) = org {
        req = req.header("X-Org-Id", o);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ("UPSTREAM".to_string(), e.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp
        .text()
        .await
        .map_err(|e| ("UPSTREAM".to_string(), e.to_string()))?;
    if status == 401 {
        return Err(("SIGNED_OUT".to_string(), hanzo_api::SIGNED_OUT_TEXT.to_string()));
    }
    let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
    if !(200..300).contains(&status) {
        let msg = parsed
            .get("detail")
            .or_else(|| parsed.get("message"))
            .or_else(|| parsed.get("error"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("HTTP {status}: {}", text.chars().take(240).collect::<String>()));
        let code = match status {
            400 => "INVALID_ARGS",
            403 => "FORBIDDEN",
            404 => "NOT_FOUND",
            409 => "CONFLICT",
            503 => "UNAVAILABLE",
            _ => "UPSTREAM",
        };
        return Err((code.to_string(), msg));
    }
    Ok(parsed)
}

/// Execute one `deploy`/`cd` action over REST against `base`.
pub async fn execute(
    client: &reqwest::Client,
    api: &HanzoApi,
    base: &str,
    raw_action: &str,
    p: &Map<String, Value>,
    who: Option<&str>,
    org: Option<&str>,
) -> Result<Value> {
    let action = canonical_action(raw_action);
    let default_timeout = Duration::from_secs(30);

    // `health` is public on cloud, so send a bearer if available without requiring one.
    if action == "health" {
        let token = api.credential(who).ok().map(|c| c.token);
        return Ok(match send_rest(
            client,
            base,
            Method::GET,
            "/v1/deploy/health",
            &[],
            None,
            token.as_deref(),
            org,
            default_timeout,
        )
        .await
        {
            Ok(v) => envelope_ok("hanzo", &action, v),
            Err((code, msg)) => envelope_err("hanzo", &action, &code, msg),
        });
    }

    let cred = match api.credential(who) {
        Ok(c) => c,
        Err(why) => return Ok(envelope_err("hanzo", &action, "NOT_AUTHENTICATED", why)),
    };
    let tok = Some(cred.token.as_str());

    let res = match action.as_str() {
        "status" => {
            let (h, g) = tokio::join!(
                send_rest(client, base, Method::GET, "/v1/deploy/health", &[], None, tok, org, default_timeout),
                send_rest(client, base, Method::GET, "/v1/deploy/gitops", &[], None, tok, org, default_timeout),
            );
            match (h, g) {
                (Ok(hv), Ok(gv)) => Ok(json!({ "health": hv, "gitops": gv })),
                (Err((_, he)), Ok(gv)) => Ok(json!({ "health": { "error": he }, "gitops": gv })),
                (Ok(hv), Err((code, ge))) => Err((code, format!("health={hv}; gitops failed: {ge}"))),
                (Err((code, he)), Err((_, ge))) => Err((code, format!("health: {he}; gitops: {ge}"))),
            }
        }
        "gitops" => {
            send_rest(client, base, Method::GET, "/v1/deploy/gitops", &[], None, tok, org, default_timeout).await
        }
        "live" => {
            let mut q = Vec::new();
            if let Some(s) = pstr(p, &["service", "name"]) {
                q.push(("service", s));
            }
            if let Some(c) = pstr(p, &["commit"]) {
                q.push(("commit", c));
            }
            send_rest(client, base, Method::GET, "/v1/deploy/live", &q, None, tok, org, default_timeout).await
        }
        "release" => {
            let mut q = Vec::new();
            if let Some(s) = pstr(p, &["service", "name"]) {
                q.push(("service", s));
            }
            if let Some(r) = pstr(p, &["repo"]) {
                q.push(("repo", r));
            }
            if let Some(v) = pstr(p, &["versions"]) {
                q.push(("versions", v));
            }
            send_rest(client, base, Method::GET, "/v1/deploy/release", &q, None, tok, org, default_timeout).await
        }
        "list" => {
            send_rest(client, base, Method::GET, "/v1/deploy/applications", &[], None, tok, org, default_timeout).await
        }
        "get" => {
            let Some(raw) = pstr(p, &["name", "app", "id"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: name"));
            };
            let name = match validate_app_name(&raw) {
                Ok(n) => n,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            send_rest(
                client,
                base,
                Method::GET,
                &format!("/v1/deploy/applications/{name}"),
                &[],
                None,
                tok,
                org,
                default_timeout,
            )
            .await
        }
        "tree" => {
            let Some(raw) = pstr(p, &["name", "app", "id"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: name"));
            };
            let name = match validate_app_name(&raw) {
                Ok(n) => n,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            send_rest(
                client,
                base,
                Method::GET,
                &format!("/v1/deploy/applications/{name}/resource-tree"),
                &[],
                None,
                tok,
                org,
                default_timeout,
            )
            .await
        }
        "syncwindows" => {
            let Some(raw) = pstr(p, &["name", "app", "id"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: name"));
            };
            let name = match validate_app_name(&raw) {
                Ok(n) => n,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            send_rest(
                client,
                base,
                Method::GET,
                &format!("/v1/deploy/applications/{name}/syncwindows"),
                &[],
                None,
                tok,
                org,
                default_timeout,
            )
            .await
        }
        "revision_metadata" => {
            let Some(raw_name) = pstr(p, &["name", "app", "id"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: name, revision"));
            };
            let Some(raw_rev) = pstr(p, &["revision", "rev"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: revision"));
            };
            let name = match validate_app_name(&raw_name) {
                Ok(n) => n,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            let rev = match validate_revision(&raw_rev) {
                Ok(r) => r,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            send_rest(
                client,
                base,
                Method::GET,
                &format!("/v1/deploy/applications/{name}/revisions/{rev}/metadata"),
                &[],
                None,
                tok,
                org,
                default_timeout,
            )
            .await
        }
        "clusters" => {
            send_rest(client, base, Method::GET, "/v1/deploy/clusters", &[], None, tok, org, default_timeout).await
        }
        "projects" => {
            send_rest(client, base, Method::GET, "/v1/deploy/projects", &[], None, tok, org, default_timeout).await
        }
        "diff" => {
            let Some(raw) = pstr(p, &["name", "app", "id"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: name (or app)"));
            };
            let name = match validate_app_name(&raw) {
                Ok(n) => n,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            send_rest(
                client,
                base,
                Method::GET,
                &format!("/v1/platform/apps/{name}/diff"),
                &[],
                None,
                tok,
                org,
                default_timeout,
            )
            .await
        }
        "sync" => {
            let Some(raw) = pstr(p, &["name", "app", "id"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: name"));
            };
            let name = match validate_app_name(&raw) {
                Ok(n) => n,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            let body = if let Some(raw_rev) = pstr(p, &["revision", "rev"]) {
                match validate_revision(&raw_rev) {
                    Ok(r) => json!({ "revision": r }),
                    Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
                }
            } else {
                json!({})
            };
            send_rest(
                client,
                base,
                Method::POST,
                &format!("/v1/deploy/applications/{name}/sync"),
                &[],
                Some(body),
                tok,
                org,
                Duration::from_secs(60),
            )
            .await
        }
        "rollback" => {
            let Some(raw) = pstr(p, &["name", "app", "id"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: name, revision"));
            };
            let Some(raw_rev) = pstr(p, &["revision", "rev"]) else {
                return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", "Required: revision"));
            };
            let name = match validate_app_name(&raw) {
                Ok(n) => n,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            let rev = match validate_revision(&raw_rev) {
                Ok(r) => r,
                Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
            };
            send_rest(
                client,
                base,
                Method::POST,
                &format!("/v1/deploy/applications/{name}/sync"),
                &[],
                Some(json!({ "revision": rev })),
                tok,
                org,
                Duration::from_secs(60),
            )
            .await
        }
        "reconcile" => {
            let mut q = Vec::new();
            let body = if let Some(raw_src) = pstr(p, &["source", "name", "app"]) {
                let src = match validate_app_name(&raw_src) {
                    Ok(n) => n,
                    Err(e) => return Ok(envelope_err("hanzo", &action, "INVALID_ARGS", e)),
                };
                q.push(("source", src.to_string()));
                json!({ "source": src })
            } else {
                json!({})
            };
            send_rest(
                client,
                base,
                Method::POST,
                "/v1/deploy/reconcile",
                &q,
                Some(body),
                tok,
                org,
                Duration::from_secs(120),
            )
            .await
        }
        _ => {
            return Ok(envelope_err(
                "hanzo",
                raw_action,
                "UNKNOWN_ACTION",
                super::no_verb("deploy", raw_action, DEPLOY_ACTIONS, &[]),
            ));
        }
    };

    Ok(match res {
        Ok(v) => envelope_ok("hanzo", &action, v),
        Err((code, msg)) => envelope_err("hanzo", &action, &code, msg),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn mock_once(status: &'static str, body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = sock.read(&mut buf).await.unwrap();
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some((head, b)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    if b.len() >= len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            sock.write_all(
                format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            String::from_utf8_lossy(&raw).to_string()
        });
        (base, handle)
    }

    #[test]
    fn validates_app_names_and_revisions() {
        assert_eq!(validate_app_name("universe-cd").unwrap(), "universe-cd");
        assert!(validate_app_name("../etc").is_err());
        assert!(validate_app_name("Upper").is_err());
        assert!(validate_revision("abc1234").is_ok());
        assert!(validate_revision("a/b").is_err());
    }

    #[tokio::test]
    async fn gitops_and_sync_route_directly_to_v1_deploy_rest() {
        let client = reqwest::Client::new();
        let home = tempfile::tempdir().unwrap();
        let api = HanzoApi::with("https://api.hanzo.ai".into(), Some("sk-admin".into()), Some(home.path()), None);

        let (base, seen) = mock_once("200 OK", r#"{"installed":true,"applications":[{"name":"universe-cd"}]}"#).await;
        let out = execute(&client, &api, &base, "gitops", &Map::new(), None, Some("admin")).await.unwrap();
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["data"]["installed"], true);
        let req = seen.await.unwrap();
        assert!(req.starts_with("GET /v1/deploy/gitops HTTP/1.1"), "{req}");
        assert!(req.to_lowercase().contains("authorization: bearer sk-admin"), "{req}");
        assert!(req.to_lowercase().contains("x-org-id: admin"), "{req}");

        let (base, seen) = mock_once("200 OK", r#"{"kind":"Application","metadata":{"name":"universe-cd"}}"#).await;
        let mut p = Map::new();
        p.insert("name".into(), json!("universe-cd"));
        p.insert("revision".into(), json!("d1e0071ba"));
        let out = execute(&client, &api, &base, "rollback", &p, None, None).await.unwrap();
        assert_eq!(out["ok"], true, "{out}");
        let req = seen.await.unwrap();
        assert!(req.starts_with("POST /v1/deploy/applications/universe-cd/sync HTTP/1.1"), "{req}");
        assert!(req.contains(r#""revision":"d1e0071ba""#), "{req}");
    }

    #[tokio::test]
    async fn reconcile_passes_source_and_401_maps_to_signed_out() {
        let client = reqwest::Client::new();
        let home = tempfile::tempdir().unwrap();
        let api = HanzoApi::with("https://api.hanzo.ai".into(), Some("sk-dead".into()), Some(home.path()), None);

        let (base, seen) = mock_once("200 OK", r#"{"instance":"hanzo-cd","synced":4,"failed":0}"#).await;
        let mut p = Map::new();
        p.insert("source".into(), json!("universe-cd"));
        let out = execute(&client, &api, &base, "reconcile", &p, None, None).await.unwrap();
        assert_eq!(out["ok"], true, "{out}");
        let req = seen.await.unwrap();
        assert!(req.starts_with("POST /v1/deploy/reconcile?source=universe-cd HTTP/1.1"), "{req}");

        let (base, _seen) = mock_once("401 Unauthorized", r#"{"detail":"unauthorized"}"#).await;
        let out = execute(&client, &api, &base, "get_deploy_applications", &Map::new(), None, None).await.unwrap();
        assert_eq!(out["ok"], false);
        assert_eq!(out["error"]["code"], "SIGNED_OUT");
    }
}
