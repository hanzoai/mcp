//! Hanzo Team account RPC and workspace-scoped tracker. Team selects a
//! short-lived workspace credential and speaks the transactor's ZAP v2
//! envelope. Never send the IAM bearer to the socket or print its URL.
use super::HanzoApi;
use anyhow::{anyhow, bail, ensure, Context as _, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderValue, AUTHORIZATION};
use tokio_tungstenite::{tungstenite::Message, WebSocketStream};

const PROJECT: &str = "tracker:class:Project";
const ISSUE: &str = "tracker:class:Issue";
const STATUS: &str = "tracker:class:IssueStatus";

fn rpc_result(reply: Value) -> Result<Value> {
    ensure!(reply["error"].is_null(), "Team refused the request");
    let Value::Object(mut obj) = reply else {
        bail!("Invalid Team reply")
    };
    obj.remove("result")
        .ok_or_else(|| anyhow!("Missing Team RPC result"))
}

async fn account(api: &HanzoApi, method: &str, params: Value) -> Result<Value> {
    let req = json!({"method": method, "params": params});
    let res = api
        .call(reqwest::Method::POST, "/v1/team/account", Some(req), &[])
        .await
        .map_err(|_| anyhow!("Team account unavailable. Check the active Hanzo login"))?;
    rpc_result(res.body)
}

fn field<'a>(data: &'a Value, name: &str) -> Result<&'a str> {
    data[name]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| anyhow!("Missing or invalid Team {name}"))
}

fn endpoint_allowed(api: &str, endpoint: &str) -> bool {
    let (Ok(base), Ok(dest)) = (reqwest::Url::parse(api), reqwest::Url::parse(endpoint)) else {
        return false;
    };
    base.scheme() == "https"
        && dest.scheme() == "wss"
        && dest.host() == base.host()
        && dest.port_or_known_default() == base.port_or_known_default()
        && dest.username().is_empty()
        && dest.password().is_none()
        && dest.query().is_none()
        && dest.fragment().is_none()
        && dest.path() == "/v1/team/transactor"
}

fn encode(id: u32, method: &str, payload: &[u8]) -> Result<Vec<u8>> {
    let total = 40 + method.len() + payload.len();
    ensure!(total < (8 << 20), "Team request too large");
    let mut buf = Vec::with_capacity(total);
    buf.extend_from_slice(b"ZAP\0");
    for n in [
        2,
        16,
        total as u32,
        id,
        0,
        if method.is_empty() { 0 } else { 16 },
        method.len() as u32,
        if payload.is_empty() {
            0
        } else {
            8 + method.len() as u32
        },
        payload.len() as u32,
    ] {
        buf.extend_from_slice(&n.to_le_bytes());
    }
    buf.extend_from_slice(method.as_bytes());
    buf.extend_from_slice(payload);
    Ok(buf)
}

fn decode(input: &[u8], expected: u32) -> Result<Option<Value>> {
    ensure!(
        input.len() >= 40 && input.len() <= (16 << 20) && &input[..4] == b"ZAP\0",
        "Invalid Team envelope"
    );
    let word = |off: usize| u32::from_le_bytes(input[off..off + 4].try_into().unwrap());
    ensure!(
        word(4) == 2 && word(8) == 16 && word(12) as usize == input.len(),
        "Invalid Team header"
    );
    if word(20) == 2 {
        return Ok(None);
    } // A broadcast is never an ACK.
    ensure!(word(20) == 1, "Unexpected Team frame kind");
    let start = 32usize
        .checked_add(word(32) as usize)
        .ok_or_else(|| anyhow!("Invalid Team offset"))?;
    let bytes = input
        .get(start..)
        .and_then(|tail| tail.get(..word(36) as usize))
        .filter(|_| start >= 40)
        .ok_or_else(|| anyhow!("Invalid Team body length"))?;
    if bytes == b"pong!" {
        return Ok(None);
    }
    let reply: Value = serde_json::from_slice(bytes).map_err(|_| anyhow!("Invalid Team reply"))?;
    if reply.get("id").is_none() {
        return Ok(None);
    }
    ensure!(
        reply["id"] == expected && word(16) == expected,
        "Unexpected Team reply identifier"
    );
    rpc_result(reply).map(Some)
}

fn rows(result: Value) -> Result<Vec<Value>> {
    match result {
        Value::Array(rows) => Ok(rows),
        Value::Object(mut obj) => match obj.remove("value") {
            Some(Value::Array(rows)) if obj.get("dataType").is_none_or(|t| t == "TotalArray") => {
                Ok(rows)
            }
            _ => bail!("Malformed Team document list"),
        },
        _ => bail!("Missing Team document list"),
    }
}

/// Unified plain TCP / rustls TLS stream so the Team transactor is reached over both `wss://` (cloud)
/// and `ws://` (local dev / unit tests) with zero OpenSSL dependency.
enum WsStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for WsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            WsStream::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            WsStream::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_flush(cx),
            WsStream::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            WsStream::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

fn tls_connector() -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add_trust_anchors(webpki_roots::TLS_SERVER_ROOTS.iter().map(|ta| {
        rustls::OwnedTrustAnchor::from_subject_spki_name_constraints(
            ta.subject,
            ta.spki,
            ta.name_constraints,
        )
    }));
    let cfg = rustls::ClientConfig::builder()
        .with_safe_defaults()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(cfg))
}

async fn dial_ws(
    url_str: &str,
    token: &str,
) -> Result<tokio_tungstenite::WebSocketStream<WsStream>> {
    let parsed = reqwest::Url::parse(url_str).with_context(|| format!("invalid URL {url_str:?}"))?;
    let tls = match parsed.scheme() {
        "wss" => true,
        "ws" => false,
        other => return Err(anyhow!("unsupported WebSocket scheme {other:?}; use wss:// or ws://")),
    };
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("missing host in {url_str:?}"))?
        .to_string();
    let port = parsed.port_or_known_default().unwrap_or(if tls { 443 } else { 80 });

    let tcp = tokio::time::timeout(
        Duration::from_secs(15),
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    .context("TCP connect timed out")?
    .with_context(|| format!("TCP connect to {host}:{port} failed"))?;

    let stream = if tls {
        let server_name = rustls::ServerName::try_from(host.as_str())
            .map_err(|_| anyhow!("invalid TLS server name {host:?}"))?;
        let tls_stream = tokio::time::timeout(
            Duration::from_secs(15),
            tls_connector().connect(server_name, tcp),
        )
        .await
        .context("TLS handshake timed out")?
        .context("TLS handshake failed")?;
        WsStream::Tls(Box::new(tls_stream))
    } else {
        WsStream::Plain(tcp)
    };

    let mut req = url_str
        .into_client_request()
        .context("failed to build WebSocket handshake request")?;
    req.headers_mut().insert(
        AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).context("invalid bearer token header")?,
    );

    let (ws, _resp) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::client_async(req, stream),
    )
    .await
    .context("WebSocket upgrade timed out")?
    .context("WebSocket upgrade failed (check IAM token / network)")?;
    Ok(ws)
}

struct Plane {
    ws: WebSocketStream<WsStream>,
    id: u32,
}

impl Plane {
    async fn connect(api: &HanzoApi, selected: &Value, slug: &str) -> Result<Self> {
        ensure!(
            field(selected, "workspaceUrl")? == slug,
            "Wrong Team workspace"
        );
        let endpoint = field(selected, "endpoint")?;
        ensure!(
            endpoint_allowed(api.base_url(), endpoint),
            "Untrusted Team endpoint"
        );
        let token = field(selected, "token")?;
        ensure!(
            token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                && !matches!(token, "." | ".."),
            "Invalid Team workspace credential"
        );
        let ws = dial_ws(&format!("{endpoint}/{token}"), token)
            .await
            .map_err(|_| anyhow!("Team transactor connection failed"))?;
        let mut conn = Self { ws, id: 0 };
        conn.call("hello", json!([])).await?;
        Ok(conn)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let id = self.id;
        let bytes = serde_json::to_vec(&json!({"id":id,"method":method,"params":params}))?;
        self.ws
            .send(Message::Binary(encode(id, method, &bytes)?.into()))
            .await
            .map_err(|_| anyhow!("Team send failed"))?;
        while let Some(msg) = self.ws.next().await {
            match msg.map_err(|_| anyhow!("Team receive failed"))? {
                Message::Binary(v) => {
                    if let Some(reply) = decode(&v, id)? {
                        return Ok(reply);
                    }
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(_) => break,
                _ => bail!("Expected a Team ZAP envelope"),
            }
        }
        bail!("Team disconnected before confirmation")
    }

    async fn find(&mut self, class: &str, query: Value) -> Result<Vec<Value>> {
        rows(self.call("findAll", json!([class, query, {}])).await?)
    }
}

fn safe_fields(doc: &Value, names: &[&str]) -> Value {
    let mut out = json!({});
    for name in names {
        if let Some(x) = doc.get(*name) {
            out[*name] = x.clone()
        }
    }
    out
}

fn category(value: &Value) -> Option<&'static str> {
    match value
        .as_str()?
        .strip_prefix("tracker:issueStatusCategory:")?
    {
        "Backlog" => Some("backlog"),
        "Unstarted" => Some("todo"),
        "Started" => Some("in_progress"),
        "Completed" => Some("done"),
        "Cancelled" => Some("canceled"),
        _ => None,
    }
}

fn one_project<'a>(projects: &'a [Value], key: &str) -> Result<&'a Value> {
    let mut found = projects.iter().filter(|p| p["identifier"] == key);
    let p = found
        .next()
        .ok_or_else(|| anyhow!("No such board in selected workspace"))?;
    ensure!(found.next().is_none(), "Ambiguous board key");
    Ok(p)
}

fn mint() -> Result<String> {
    let mut bytes = [0u8; 12];
    getrandom::getrandom(&mut bytes).map_err(|_| anyhow!("No transaction ID available"))?;
    Ok(bytes.iter().map(|v| format!("{v:02x}")).collect())
}

fn anchor(args: &Value) -> Result<String> {
    super::anchor(args["session"].as_str(), args["extRef"].as_str())
        .filter(|s| s.len() <= 512)
        .ok_or_else(|| anyhow!("Team writes require a session or extRef"))
}

fn desired(args: &Value, cols: &[Value], space: &str, creating: bool) -> Result<Value> {
    for key in args
        .as_object()
        .ok_or_else(|| anyhow!("Invalid Team action"))?
        .keys()
    {
        ensure!(
            matches!(
                key.as_str(),
                "action"
                    | "workspace"
                    | "key"
                    | "title"
                    | "description"
                    | "status"
                    | "session"
                    | "extRef"
                    | "priority"
                    | "number"
                    | "source"
            ),
            "Unsupported Team write field {key}"
        );
    }
    ensure!(
        args.get("source").is_none_or(|v| v == "agent"),
        "Team work-item writes use agent attribution"
    );
    let mut attrs = json!({});
    if creating || args.get("title").is_some() {
        let s = field(args, "title")?.trim();
        ensure!(s.len() <= 500, "Issue title exceeds 500 bytes");
        attrs["title"] = json!(s);
    }
    if let Some(v) = args.get("description") {
        ensure!(
            v.as_str().is_some_and(|s| s.len() <= 65536),
            "Invalid Team description"
        );
        attrs["description"] = v.clone();
    }
    if creating || args.get("priority").is_some() {
        let name = if args.get("priority").is_some() {
            field(args, "priority")?
        } else {
            "none"
        };
        attrs["priority"] = json!(["none", "urgent", "high", "medium", "low"]
            .iter()
            .position(|s| *s == name)
            .ok_or_else(|| anyhow!("Unknown Team priority"))?);
    }
    if creating || args.get("status").is_some() {
        let name = if args.get("status").is_some() {
            field(args, "status")?
        } else {
            "backlog"
        };
        let mut found = cols
            .iter()
            .filter(|c| c["space"] == space && category(&c["category"]) == Some(name));
        let col = found
            .next()
            .ok_or_else(|| anyhow!("No such status on this board"))?;
        ensure!(
            found.next().is_none(),
            "Multiple workflow states for this category"
        );
        attrs["status"] = json!(field(col, "_id")?);
    }
    ensure!(
        attrs.as_object().is_some_and(|m| !m.is_empty()),
        "No Team issue fields to write"
    );
    Ok(attrs)
}

fn same_fields(doc: &Value, wanted: &Value) -> bool {
    wanted
        .as_object()
        .is_some_and(|m| m.iter().all(|(k, v)| doc.get(k) == Some(v)))
}

struct Change {
    tx: Option<Value>,
    id: String,
    number: u64,
    expected: Value,
}

// Use the same conditional transaction primitive as the Team client.
// Test and write visibility, identity, number and version in one store lock.
fn prepare(
    action: &str,
    args: &Value,
    by: &str,
    project: &Value,
    cols: &[Value],
    docs: &[Value],
) -> Result<Change> {
    ensure!(
        project["private"] == true && project["archived"] == false,
        "Select an active private Team board to write"
    );
    ensure!(
        action == "create" || action == "update",
        "Invalid Team change"
    );
    let space = field(project, "_id")?;
    let creating = action == "create";
    let key = anchor(args)?;
    let wanted = desired(args, cols, space, creating)?;
    ensure!(
        docs.iter().all(|d| d["space"] == space),
        "Unexpected Team issue scope"
    );
    let owned: Vec<_> = docs.iter().filter(|d| d["extRef"] == key).collect();
    ensure!(owned.len() <= 1, "Ambiguous Team issue anchor");
    let mut matches = vec![
        json!({"_class":PROJECT,"query":{"_id":space,"private":true,"archived":false,"identifier":project["identifier"]}}),
    ];
    if let Some(status) = wanted.get("status") {
        matches.push(json!({"_class":STATUS,"query":{"_id":status,"space":space}}));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    let id = mint()?;
    let mut tx = json!({"_id":id,"space":"core:space:Tx","objectSpace":space,"objectClass":ISSUE,"modifiedBy":by,"modifiedOn":now});
    let mut conditions = vec![];
    let (item_id, number) = if let Some(doc) = owned.first() {
        ensure!(
            doc["source"] == "agent",
            "Anchor belongs to a non-agent issue"
        );
        let n = doc["number"]
            .as_u64()
            .ok_or_else(|| anyhow!("Missing Team issue number"))?;
        ensure!(
            docs.iter().filter(|d| d["number"] == n).count() == 1,
            "Ambiguous Team issue number"
        );
        let item_id = field(doc, "_id")?.to_string();
        ensure!(
            (creating && args.get("number").is_none()) || (!creating && args["number"] == n),
            "Issue number does not match anchor"
        );
        if same_fields(doc, &wanted) {
            return Ok(Change {
                tx: None,
                id: item_id,
                number: n,
                expected: wanted,
            });
        }
        ensure!(
            !creating,
            "This anchor already exists. Use update with the matching number"
        );
        ensure!(doc["modifiedOn"].is_number(), "Missing Team version");
        matches.push(json!({"_class":ISSUE,"query":{"space":space,"_id":item_id,"modifiedOn":doc["modifiedOn"],"number":n,"extRef":key,"source":"agent"}}));
        tx["_class"] = json!("core:class:TxUpdateDoc");
        tx["operations"] = wanted.clone();
        (item_id, n)
    } else {
        ensure!(creating, "No agent issue for this anchor");
        ensure!(args.get("number").is_none(), "Team allocates issue numbers");
        let n = docs
            .iter()
            .filter_map(|d| d["number"].as_u64())
            .max()
            .unwrap_or(0)
            .max(project["sequence"].as_u64().unwrap_or(0))
            .checked_add(1)
            .filter(|x| *x <= 9_007_199_254_740_991)
            .ok_or_else(|| anyhow!("Invalid issue sequence"))?;
        conditions.push(json!({"_class":ISSUE,"query":{"space":space,"number":n}}));
        conditions.push(json!({"_class":ISSUE,"query":{"space":space,"extRef":key}}));
        let mut attrs = json!({"number":n,"rank":"i","assignee":null,"subIssues":0,"comments":0,"attachments":0,
            "estimation":0,"reportedTime":0,"remainingTime":0,"source":"agent","extRef":key});
        attrs
            .as_object_mut()
            .unwrap()
            .extend(wanted.as_object().unwrap().clone());
        tx["_class"] = json!("core:class:TxCreateDoc");
        tx["attributes"] = attrs;
        (mint()?, n)
    };
    tx["objectId"] = json!(item_id);
    let apply = json!({"_id":mint()?,"_class":"core:class:TxApplyIf","space":"core:space:Tx","objectSpace":"core:space:Tx",
        "modifiedBy":by,"modifiedOn":now,"match":matches,"notMatch":conditions,"txes":[tx]});
    Ok(Change {
        tx: Some(apply),
        id: item_id,
        number,
        expected: wanted,
    })
}

async fn apply(plane: &mut Plane, change: Change, project: &Value, args: &Value) -> Result<Value> {
    let reused = change.tx.is_none();
    if let Some(tx) = change.tx {
        let ack = plane.call("tx", json!([tx])).await?;
        ensure!(
            ack["success"] == true,
            "Team precondition failed. Re-read the board before retrying"
        );
    }
    let key = anchor(args)?;
    let matches = plane
        .find(ISSUE, json!({"space":project["_id"],"extRef":key}))
        .await?;
    ensure!(
        matches.len() == 1
            && matches[0]["space"] == project["_id"]
            && matches[0]["extRef"] == key
            && matches[0]["source"] == "agent"
            && matches[0]["number"] == change.number
            && matches[0]["_id"] == change.id
            && same_fields(&matches[0], &change.expected),
        "Team readback failed. Reconcile by extRef before retrying"
    );
    Ok(
        json!({"id":change.id,"number":change.number,"key":project["identifier"],"extRef":key,"verified":true,"unchanged":reused}),
    )
}

async fn tracker(plane: &mut Plane, action: &str, args: &Value, account: &str) -> Result<Value> {
    let projects = plane.find(PROJECT, json!({})).await?;
    if action == "boards" {
        return Ok(Value::Array(projects.iter().map(|p|json!({
            "id":p["_id"],"name":p["name"],"key":p["identifier"],"private":p["private"],"archived":p["archived"]
        })).collect()));
    }
    let key = field(args, "key")?.trim().to_ascii_uppercase();
    let p = one_project(&projects, &key)?;
    let space = field(p, "_id")?;
    let cols = plane.find(STATUS, json!({"space":space})).await?;
    let all = plane.find(ISSUE, json!({"space":space})).await?;
    if matches!(action, "create" | "update") {
        let by = format!("hanzo:{}", account.trim_start_matches("hanzo:"));
        let change = prepare(action, args, &by, p, &cols, &all)?;
        return apply(plane, change, p, args).await;
    }
    let mut issues = vec![];
    for doc in all {
        ensure!(doc["space"] == space, "Unexpected Team issue scope");
        let mut item = safe_fields(
            &doc,
            &[
                "number",
                "title",
                "description",
                "priority",
                "assignee",
                "extRef",
                "kind",
                "source",
                "repo",
            ],
        );
        item["id"] = doc["_id"].clone();
        item["key"] = json!(key);
        let status = cols
            .iter()
            .find(|s| s["_id"] == doc["status"] && s["space"] == space);
        item["status"] = json!(status.and_then(|s| category(&s["category"])));
        if ["status", "repo", "source", "kind", "extRef"]
            .iter()
            .all(|f| args.get(*f).is_none_or(|want| item[*f] == *want))
        {
            issues.push(item);
        }
    }
    Ok(Value::Array(issues))
}

pub(super) async fn run(api: &HanzoApi, action: &str, args: &Value) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(25), async {
        if action == "workspaces" {
            let spaces = rows(account(api, "getUserWorkspaces", json!({})).await?)?;
            return Ok(Value::Array(
                spaces
                    .iter()
                    .filter(|s| s["isDisabled"] != true)
                    .map(|s| safe_fields(s, &["url", "name", "org"]))
                    .collect(),
            ));
        }
        ensure!(
            matches!(action, "boards" | "issues" | "create" | "update"),
            "Unsupported Team action"
        );
        let slug = field(args, "workspace")?;
        let selected = account(api, "selectWorkspace", json!({"workspaceUrl":slug})).await?;
        let mut plane = Plane::connect(api, &selected, slug).await?;
        let result = tracker(&mut plane, action, args, field(&selected, "account")?).await;
        let _ = plane.ws.close(None).await;
        result
    })
    .await
    .map_err(|_| anyhow!("Team timed out before confirmation"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn team_writes_require_private_unique_issue_and_conditional_create() {
        let p =
            json!({"_id":"board","identifier":"PLAN","private":true,"archived":false,"sequence":6});
        let cols =
            [json!({"_id":"s","space":"board","category":"tracker:issueStatusCategory:Backlog"})];
        let create = json!({"title":"Plan", "extRef":"id"});
        let plan = prepare("create", &create, "by", &p, &cols, &[]).unwrap();
        assert_eq!(plan.number, 7);
        let tx = plan.tx.unwrap();
        assert_eq!(tx["notMatch"].as_array().unwrap().len(), 2);
        assert_eq!(tx["match"][0]["query"]["private"], true);
        let mut doc = tx["txes"][0]["attributes"].clone();
        doc["space"] = json!("board");
        doc["modifiedOn"] = json!(369);
        doc["_id"] = json!(plan.id);
        let docs = std::slice::from_ref(&doc);
        assert!(prepare("create", &create, "by", &p, &cols, docs)
            .unwrap()
            .tx
            .is_none());
        assert!(prepare(
            "create",
            &json!({"title":"Other","extRef":"id"}),
            "by",
            &p,
            &cols,
            docs
        )
        .is_err());
        assert!(prepare(
            "update",
            &json!({"title":"New","extRef":"id","number":4}),
            "by",
            &p,
            &cols,
            docs
        )
        .is_err());
        let tx = prepare(
            "update",
            &json!({"title":"New","extRef":"id","number":7}),
            "by",
            &p,
            &cols,
            docs,
        )
        .unwrap()
        .tx
        .unwrap();
        assert_eq!(tx["match"][1]["query"]["modifiedOn"], 369);
        assert_eq!(tx["txes"][0]["operations"], json!({"title":"New"}));
        let mut p = p;
        p["private"] = json!(false);
        assert!(prepare("create", &create, "by", &p, &cols, &[]).is_err());
    }
    #[test]
    fn team_refuses_unknown_status_fields_and_missing_reference() {
        let p = json!({"_id":"board","identifier":"PLAN","private":true,"archived":false});
        let status =
            json!({"_id":"s","space":"other","category":"tracker:issueStatusCategory:Backlog"});
        let cols = [status];
        assert!(prepare(
            "create",
            &json!({"title":"plan","extRef":"id"}),
            "by",
            &p,
            &cols,
            &[]
        )
        .is_err());
        assert!(anchor(&json!({})).is_err());
        assert!(desired(&json!({"assignee":"test"}), &[], "space", false).is_err());
        assert!(desired(&json!({"status":"other"}), &[], "space", false).is_err());
    }
    #[test]
    fn team_cloud_golden_envelope() {
        let b = encode(1, "hi", b"X").unwrap();
        assert_eq!(b.iter().map(|byte|format!("{byte:02x}")).collect::<String>(),
            "5a41500002000000100000002b000000010000000000000010000000020000000a00000001000000686958");
    }
    #[test]
    fn team_ignores_broadcast_and_rejects_false_receipts() {
        let mut b = encode(23, "tx", br#"{"id":23,"result":{"success":true}}"#).unwrap();
        b[20] = 2;
        assert_eq!(decode(&b, 23).unwrap(), None);
        b[20] = 1;
        assert_eq!(decode(&b, 23).unwrap().unwrap()["success"], true);
        assert!(decode(&b, 12).is_err());
        for n in 0..b.len() {
            assert!(decode(&b[..n], 23).is_err())
        }
        b[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&b, 23).is_err());
        let mut e = encode(23, "tx", br#"{"id":23,"error":"secret"}"#).unwrap();
        e[20] = 1;
        assert!(!decode(&e, 23).unwrap_err().to_string().contains("secret"));
    }
    #[test]
    fn team_scopes_credential_to_tls_and_trusted_origin() {
        let allowed = |e| endpoint_allowed("https://api.example.org", e);
        assert!(allowed("wss://api.example.org/v1/team/transactor"));
        for bad in [
            "ws://api.example.org/v1/team/transactor",
            "wss://untrusted.example.org/v1/team/transactor",
            "wss://api.example.org:8443/v1/team/transactor",
            "wss://other@api.example.org/v1/team/transactor",
            "wss://api.example.org/v1/team/transactor?x",
            "wss://api.example.org/v1/other",
        ] {
            assert!(!allowed(bad));
        }
    }
    #[test]
    fn team_documents_require_unambiguous_scope() {
        assert!(rows(json!({"body":"not found","status":404})).is_err());
        assert!(rpc_result(json!({"error":{"code":"unauthorized"}})).is_err());
        let boards =
            rows(json!({"dataType":"TotalArray","value":[{"identifier":"A"},{"identifier":"A"}]}))
                .unwrap();
        assert!(one_project(&boards, "A").is_err());
        assert!(one_project(&boards, "B").is_err());
        assert_eq!(
            safe_fields(&json!({"token":"never","url":"abc"}), &["url"]),
            json!({"url":"abc"})
        );
    }
}
