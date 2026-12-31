//! `hanzo`: the door to Hanzo Cloud (HIP-0300).
//!
//! `list`, `describe` and `call` over what the cloud publishes at `GET /v1` and `GET /v1/<svc>`,
//! read on demand and revalidated by ETag. A unary or job call goes through `/v1/mcp`, which
//! keeps credential and authority operations off the agent surface; a stream is read at its own
//! address once that same door says it serves the operation.
//!
//! Answered on this machine: `iam` `whoami` and `use`, the `broker`, and hanzod's `node`,
//! `ledger`, `mine`, `share` and `contribution`. A call may name the identity it acts as (`as`)
//! and the org it acts in (`org`, else `HANZO_ORG`, sent as `X-Org-Id`). A failure is
//! `{code, why}`.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use super::envelope_err;
use super::envelope_ok;
use crate::hanzo_api::{self, Credential, HanzoApi, Source};
use crate::{Ctx, ToolResult};

const ACTIONS: &[&str] = &["list", "describe", "call"];

/// The most a stream call returns, and how long it listens.
const STREAM_BYTES: usize = 1 << 20;
const STREAM_TIME: Duration = Duration::from_secs(600);

/// Verbs of a svc that this machine answers: `(verb, does)`.
fn local_verbs(svc: &str) -> Vec<(&'static str, &'static str)> {
    match svc {
        "iam" => vec![("whoami", "Who is acting"), ("use", "Act as another identity in this process: args {identity}")],
        "broker" => crate::broker::ACTIONS.iter().map(|v| (*v, "Local signed tools and consented connections")).collect(),
        "node" => ["status", "health", "worker"].iter().map(|v| (*v, "This machine's hanzod")).collect(),
        "ledger" => ["status", "start", "stop", "stake"].iter().map(|v| (*v, "This machine's chain")).collect(),
        "mine" => ["status", "start", "stop"].iter().map(|v| (*v, "This machine's mining")).collect(),
        "share" => ["get", "set"].iter().map(|v| (*v, "What this machine shares")).collect(),
        "contribution" => ["get", "set"].iter().map(|v| (*v, "What this machine contributes")).collect(),
        _ => Vec::new(),
    }
}

/// Svcs this machine answers, with what each does.
const LOCAL: &[(&str, &str)] = &[
    ("iam", "Identity"),
    ("broker", "Local signed tools and consented connections"),
    ("node", "This machine's hanzod"),
    ("ledger", "This machine's chain"),
    ("mine", "This machine's mining"),
    ("share", "What this machine shares"),
    ("contribution", "What this machine contributes"),
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HanzoToolArgs {
    pub action: Option<String>,
    pub svc: Option<String>,
    pub verb: Option<String>,
    pub args: Option<Value>,
    /// Act as this login identity (`owner` or `owner/name`) for this call.
    #[serde(rename = "as")]
    pub who: Option<String>,
    /// Act in this org: sent as `X-Org-Id`.
    pub org: Option<String>,
}

pub struct HanzoToolDefinition;

impl HanzoToolDefinition {
    pub fn schema() -> Value {
        json!({
            "name": "hanzo",
            "description": "Hanzo Cloud. list: every svc. describe svc: its verbs; with verb: in and out schema. call svc verb args. Identity: call svc=iam verb=whoami|use.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ACTIONS },
                    "svc": { "type": "string" },
                    "verb": { "type": "string" },
                    "args": { "type": "object", "description": "The verb's input" },
                    "as": { "type": "string", "description": "Identity for this call: owner or owner/name" },
                    "org": { "type": "string", "description": "Org for this call (X-Org-Id)" }
                },
                "required": ["action"]
            }
        })
    }
}

/// A refusal: `{code, why}`.
#[derive(Debug)]
struct Fail {
    code: String,
    why: String,
}

fn fail(code: &str, why: impl Into<String>) -> Fail {
    let why = why.into();
    let code = if why == hanzo_api::SIGNED_OUT_TEXT { "SIGNED_OUT" } else { code };
    Fail { code: code.into(), why }
}

type Answer = std::result::Result<Value, Fail>;

/// A local envelope `{ok,data,error}` as an answer.
fn open(envelope: Value) -> Answer {
    if envelope["ok"] == true {
        return Ok(envelope["data"].clone());
    }
    Err(fail(
        envelope["error"]["code"].as_str().unwrap_or("REFUSED"),
        envelope["error"]["message"].as_str().unwrap_or("refused"),
    ))
}

/// A svc or verb as it may appear in an address.
fn name_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('.')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// One path segment, percent-encoded.
fn segment(value: &str) -> Option<String> {
    if value.is_empty() || value == "." || value == ".." {
        return None;
    }
    Some(value.bytes().map(|b| {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            (b as char).to_string()
        } else {
            format!("%{b:02X}")
        }
    }).collect())
}

/// A published address with its `{name}` segments taken out of `input`. Only `/v1/...` on this
/// cloud is an address, so the bearer goes nowhere else.
fn address(href: &str, input: &mut Map<String, Value>) -> std::result::Result<String, Fail> {
    let bad = || fail("BAD_ADDRESS", format!("not a cloud address: {href}"));
    if !href.starts_with("/v1/") || href.contains("//") || href.contains(['?', '#', '\\', '%']) {
        return Err(bad());
    }
    let mut out = Vec::new();
    for part in href.split('/') {
        match part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
            Some(name) => {
                let value = match input.remove(name) {
                    Some(Value::String(s)) => s,
                    Some(Value::Number(n)) => n.to_string(),
                    _ => return Err(fail("INVALID_ARGS", format!("Required: {name}"))),
                };
                out.push(segment(&value).ok_or_else(|| fail("INVALID_ARGS", format!("not a path value: {name}")))?);
            }
            None if part == "." || part == ".." => return Err(bad()),
            None => out.push(part.to_string()),
        }
    }
    Ok(out.join("/"))
}

/// A non-success answer from the cloud.
fn status_fail(status: u16, body: &str) -> Fail {
    if status == 401 {
        return fail("SIGNED_OUT", hanzo_api::SIGNED_OUT_TEXT);
    }
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let why = ["why", "message", "detail", "error"]
        .iter()
        .find_map(|k| parsed[*k].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("HTTP {status}"));
    let code = match (parsed["code"].as_str(), status) {
        (_, 410) => "GONE",
        (Some(code), _) => code,
        (None, 403) => "FORBIDDEN",
        (None, 404) => "NOT_FOUND",
        _ => "UPSTREAM",
    };
    fail(code, why)
}

/// The operation's answer out of an MCP result.
fn out(result: Value) -> Value {
    match result["content"][0]["text"].as_str() {
        Some(text) => serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
        None => result,
    }
}

/// A job's answer: its id.
fn job(out: Value) -> Value {
    let id = [&out["id"], &out["data"]["id"]].into_iter().find(|v| !v.is_null()).cloned();
    match id {
        Some(id) => json!({ "id": id }),
        None => out,
    }
}

/// ETag and body by `(url, token, org)`: what one identity may see is never answered to another.
type Cache = HashMap<(String, String, String), (String, Value)>;

pub struct HanzoTool {
    api: HanzoApi,
    /// [`hanzo_api::env_base_url`].
    base: String,
    cache: Mutex<Cache>,
    /// Explicit broker state paths (else `Broker::from_env()`).
    broker_paths: Option<crate::broker::state::Paths>,
    broker_agent: Option<String>,
}

impl Default for HanzoTool {
    fn default() -> Self {
        Self::new()
    }
}

impl HanzoTool {
    pub fn new() -> Self {
        let api = HanzoApi::from_env();
        Self {
            base: api.base_url().to_string(),
            api,
            cache: Mutex::default(),
            broker_paths: None,
            broker_agent: None,
        }
    }

    /// Bound to explicit broker state paths, agent id and cloud base URL.
    pub fn with_broker(base: String, paths: crate::broker::state::Paths, agent: String) -> Self {
        Self {
            api: HanzoApi::from_env(),
            base,
            cache: Mutex::default(),
            broker_paths: Some(paths),
            broker_agent: Some(agent),
        }
    }

    fn broker(&self) -> crate::broker::Broker {
        match (&self.broker_paths, &self.broker_agent) {
            (Some(paths), Some(agent)) => crate::broker::Broker::at(paths.clone(), agent, &self.base),
            (Some(paths), None) => {
                let agent = crate::broker::Broker::from_env().agent;
                crate::broker::Broker::at(paths.clone(), &agent, &self.base)
            }
            _ => crate::broker::Broker::from_env(),
        }
    }

    pub async fn execute(&self, args: HanzoToolArgs) -> Result<ToolResult> {
        self.execute_with(args, &Ctx::default()).await
    }

    pub async fn execute_with(&self, args: HanzoToolArgs, ctx: &Ctx) -> Result<ToolResult> {
        Ok(match self.answer(&args, ctx).await {
            Ok(content) => ToolResult::ok(content),
            Err(Fail { code, why }) => {
                let content = json!({ "code": code, "why": why });
                ToolResult { success: false, error: Some(content.to_string()), content }
            }
        })
    }

    async fn answer(&self, args: &HanzoToolArgs, ctx: &Ctx) -> Answer {
        let org = args.org.as_deref().map(str::trim).filter(|o| !o.is_empty());
        if org.is_some_and(|o| !org_ok(o)) {
            return Err(fail("INVALID_ARGS", "org: a slug (letters, digits, . _ -)"));
        }
        let env = hanzo_api::env_org();
        let org = org.or(env.as_deref());
        let svc = args.svc.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let verb = args.verb.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if svc.into_iter().chain(verb).any(|n| !name_ok(n)) {
            return Err(fail("INVALID_ARGS", "svc and verb are names (letters, digits, . _ -)"));
        }
        let action = args.action.as_deref().unwrap_or_default();
        match (action, svc, verb) {
            ("list", _, _) => self.list(args.who.as_deref(), org).await,
            ("describe", Some(svc), verb) => self.describe(svc, verb, args.who.as_deref(), org).await,
            ("call", Some(svc), Some(verb)) => self.call(svc, verb, args, org, ctx).await,
            ("describe", None, _) => Err(fail("INVALID_ARGS", "Required: svc")),
            ("call", _, _) => Err(fail("INVALID_ARGS", "Required: svc, verb")),
            _ => Err(fail("UNKNOWN_ACTION", super::no_verb("hanzo", action, ACTIONS, &[]))),
        }
    }

    /// GET `path` of the cloud, anonymous when nobody is signed in.
    async fn read(&self, path: &str, query: &[(&str, &str)], who: Option<&str>, org: Option<&str>) -> Answer {
        let token = match self.api.credential(who) {
            Ok(c) => c.token,
            Err(why) if who.is_some() => return Err(fail("NOT_AUTHENTICATED", why)),
            Err(_) => String::new(),
        };
        let url = format!("{}{path}", self.base.trim_end_matches('/'));
        let key = (
            format!("{url}?{}", query.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")),
            token.clone(),
            org.unwrap_or_default().to_string(),
        );
        let held = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
        let mut req = hanzo_api::shared_no_redirect_client().get(&url).query(query);
        if !token.is_empty() {
            req = req.bearer_auth(&token);
        }
        if let Some(org) = org {
            req = req.header("X-Org-Id", org);
        }
        if let Some((etag, _)) = &held {
            req = req.header("If-None-Match", etag);
        }
        let resp = req.send().await.map_err(|e| fail("UPSTREAM", e.to_string()))?;
        let status = resp.status().as_u16();
        if status == 304 {
            if let Some((_, body)) = held {
                return Ok(body);
            }
        }
        let etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).map(str::to_string);
        let text = resp.text().await.map_err(|e| fail("UPSTREAM", e.to_string()))?;
        if !(200..300).contains(&status) {
            return Err(status_fail(status, &text));
        }
        let body: Value = serde_json::from_str(&text).map_err(|e| fail("UPSTREAM", e.to_string()))?;
        if let Some(etag) = etag {
            self.cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (etag, body.clone()));
        }
        Ok(body)
    }

    async fn list(&self, who: Option<&str>, org: Option<&str>) -> Answer {
        let root = self.read("/v1", &[], who, org).await?;
        let mut rows: Vec<Value> = root["capabilities"]
            .as_array()
            .ok_or_else(|| fail("UPSTREAM", "GET /v1 lists no capabilities"))?
            .iter()
            .map(|c| json!({ "svc": c["name"], "does": c["description"] }))
            .collect();
        for (svc, does) in LOCAL {
            if !rows.iter().any(|r| r["svc"] == *svc) {
                rows.push(json!({ "svc": svc, "does": does }));
            }
        }
        Ok(Value::Array(rows))
    }

    /// The operations `GET /v1/<svc>` lists. A svc that reads its own root has no index.
    async fn operations(&self, svc: &str, who: Option<&str>, org: Option<&str>) -> std::result::Result<Vec<Value>, Fail> {
        let index = self.read(&format!("/v1/{svc}"), &[], who, org).await?;
        match (index["name"].as_str(), index["operations"].as_array()) {
            (Some(name), Some(ops)) if name == svc => Ok(ops.clone()),
            _ => Err(fail("NO_INDEX", format!("GET /v1/{svc} publishes no verbs"))),
        }
    }

    async fn describe(&self, svc: &str, verb: Option<&str>, who: Option<&str>, org: Option<&str>) -> Answer {
        let local = local_verbs(svc);
        if let Some(verb) = verb {
            if let Some((_, does)) = local.iter().find(|(v, _)| *v == verb) {
                return Ok(json!({ "in": { "type": "object" }, "out": {}, "does": does }));
            }
            let detail = self.read(&format!("/v1/{svc}"), &[("verb", verb)], who, org).await?;
            if detail["verb"].as_str() != Some(verb) {
                return Err(fail("NOT_FOUND", format!("{svc} describes no verb {verb}")));
            }
            return Ok(json!({ "in": detail["in"], "out": detail["out"] }));
        }
        let mut rows: Vec<Value> = local.iter().map(|(v, does)| json!({ "verb": v, "kind": "unary", "does": does })).collect();
        match self.operations(svc, who, org).await {
            Ok(ops) => rows.extend(
                ops.iter()
                    .filter(|o| !local.iter().any(|(v, _)| o["verb"] == *v))
                    .map(|o| json!({ "verb": o["verb"], "kind": o["kind"], "does": o["does"] })),
            ),
            Err(why) if rows.is_empty() => return Err(why),
            Err(_) => {}
        }
        Ok(Value::Array(rows))
    }

    async fn call(&self, svc: &str, verb: &str, args: &HanzoToolArgs, org: Option<&str>, ctx: &Ctx) -> Answer {
        let mut input = match &args.args {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(o)) => o.clone(),
            Some(_) => return Err(fail("INVALID_ARGS", "args: an object")),
        };
        let who = args.who.as_deref().map(str::trim).filter(|w| !w.is_empty());

        if local_verbs(svc).iter().any(|(v, _)| *v == verb) {
            return match svc {
                "iam" => self.identity(verb, who, &input),
                "broker" if who.is_some() => Err(fail("INVALID_ARGS", "as: the broker acts for this process's agent")),
                "broker" => {
                    input.remove("action");
                    open(self.broker().execute(verb, &Value::Object(input)).await)
                }
                _ => {
                    let token = match who {
                        Some(_) => Some(self.api.credential(who).map_err(|why| fail("NOT_AUTHENTICATED", why))?.token),
                        None => self.api.key(),
                    };
                    open(self.dispatch_local_node(svc, verb, &input, token.as_deref(), org).await)
                }
            };
        }

        // The id as the cloud spells it: the verb itself where it is still a whole id.
        let spelled = if verb.contains('_') { verb.to_string() } else { format!("{svc}.{verb}") };
        self.gate(svc, &spelled, &input)?;
        let cred = self.api.credential(who).map_err(|why| fail("NOT_AUTHENTICATED", why))?;

        // The operation is one `svc` lists, never a name the caller spells past it.
        let row = match self.operations(svc, who, org).await {
            Ok(ops) => ops
                .into_iter()
                .find(|o| o["verb"] == verb)
                .ok_or_else(|| fail("NOT_FOUND", format!("{svc} has no verb {verb}")))?,
            Err(e) if e.code == "NO_INDEX" => json!({ "operationId": spelled }),
            Err(e) => return Err(e),
        };
        let op = row["operationId"].as_str().ok_or_else(|| fail("UPSTREAM", "an operation with no id"))?;
        if op != spelled {
            self.gate(svc, op, &input)?;
        }

        if row["kind"] == "stream" {
            return self.stream(&row, input, &cred, org, ctx).await;
        }

        let client = hanzo_api::shared_http_client_ref();
        let result = fleet(client, &self.base, svc, op, &input, &cred.token, org)
            .await
            .map_err(|e| fail("UPSTREAM", e.to_string()))?
            .map_err(|why| fail("REFUSED", why))?;
        Ok(match row["kind"].as_str() {
            Some("job") => job(out(result)),
            _ => out(result),
        })
    }

    /// An operation on a connection is held to the broker's mode, grants and revocations, and a
    /// connection's raw token stays with the cloud broker.
    fn gate(&self, svc: &str, op: &str, input: &Map<String, Value>) -> std::result::Result<(), Fail> {
        let id = op.to_ascii_lowercase();
        let of = |name: &str| svc == name || id.starts_with(&format!("{name}.")) || id.split(['_', '-']).nth(1) == Some(name);
        if !of("provider") && !of("connection") {
            return Ok(());
        }
        if id.contains("token") {
            return Err(fail("WITHHELD", "a connection's token stays with the cloud broker; use call svc=broker verb=use"));
        }
        self.broker().authorize_provider_op(op, input).map_err(|(code, why)| fail(code, why))
    }

    /// Reads a server-sent stream, reporting each event as progress, until it ends, the caller
    /// cancels, or a bound is reached.
    async fn stream(&self, row: &Value, mut input: Map<String, Value>, cred: &Credential, org: Option<&str>, ctx: &Ctx) -> Answer {
        let op = row["operationId"].as_str().unwrap_or_default();
        // The same door that withholds an operation from a unary call withholds it here.
        let client = hanzo_api::shared_http_client_ref();
        fleet(client, &self.base, "describe", op, &Map::new(), &cred.token, org)
            .await
            .map_err(|e| fail("UPSTREAM", e.to_string()))?
            .map_err(|why| fail("REFUSED", why))?;

        let method = reqwest::Method::from_bytes(row["method"].as_str().unwrap_or_default().as_bytes())
            .map_err(|_| fail("UPSTREAM", "an operation with no method"))?;
        let path = address(row["href"].as_str().unwrap_or_default(), &mut input)?;
        let query = method == reqwest::Method::GET || method == reqwest::Method::DELETE;
        let url = format!("{}{path}", self.base.trim_end_matches('/'));
        let mut req = hanzo_api::shared_no_redirect_client()
            .request(method, url)
            .timeout(STREAM_TIME)
            .header("Accept", "text/event-stream")
            .bearer_auth(&cred.token);
        if let Some(org) = org {
            req = req.header("X-Org-Id", org);
        }
        req = if query {
            let pairs: Vec<(String, String)> = input
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())))
                .collect();
            req.query(&pairs)
        } else {
            req.json(&input)
        };
        let mut resp = req.send().await.map_err(|e| fail("UPSTREAM", e.to_string()))?;
        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(status_fail(status, &text));
        }

        let (mut raw, mut sent, mut seen, mut truncated) = (Vec::new(), 0usize, 0u32, false);
        loop {
            let chunk = tokio::select! {
                _ = ctx.cancelled() => return Err(fail("CANCELLED", "cancelled by the caller")),
                chunk = resp.chunk() => chunk,
            };
            match chunk {
                Ok(Some(bytes)) => raw.extend_from_slice(&bytes),
                Ok(None) => break,
                Err(e) if e.is_timeout() => {
                    truncated = true;
                    break;
                }
                Err(e) => return Err(fail("UPSTREAM", e.to_string())),
            }
            while let Some(end) = raw[sent..].iter().position(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(&raw[sent..sent + end]).trim_end().to_string();
                sent += end + 1;
                if let Some(data) = line.strip_prefix("data:") {
                    seen += 1;
                    ctx.progress(f64::from(seen), None, Some(data.trim_start()));
                }
            }
            if raw.len() >= STREAM_BYTES {
                raw.truncate(STREAM_BYTES);
                truncated = true;
                break;
            }
        }
        let events: Vec<Value> = String::from_utf8_lossy(&raw)
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim_start)
            .filter(|d| *d != "[DONE]")
            .map(|d| serde_json::from_str(d).unwrap_or_else(|_| json!(d)))
            .collect();
        Ok(json!({ "events": events, "truncated": truncated }))
    }

    /// `iam` `whoami` and `use`, answered from the credentials on this machine.
    fn identity(&self, verb: &str, who: Option<&str>, input: &Map<String, Value>) -> Answer {
        if verb == "whoami" {
            return Ok(self.whoami(who));
        }
        let named = input.get("identity").and_then(Value::as_str).map(str::trim).filter(|i| !i.is_empty());
        let Some(id) = named else {
            hanzo_api::set_using(None);
            return Ok(json!({ "using": null, "scope": "this MCP process only" }));
        };
        // Held, or the CLI's sentence: never an identity this process cannot speak as.
        self.api.credential(Some(id)).map_err(|why| fail("NOT_AUTHENTICATED", why))?;
        hanzo_api::set_using(Some(id.to_string()));
        let mut who = self.whoami(None);
        who["scope"] = json!("this MCP process only");
        Ok(who)
    }

    /// Who is acting, and how that was decided. Never a token: a key is its prefix.
    fn whoami(&self, who: Option<&str>) -> Value {
        let using = hanzo_api::using();
        let Credential { source, token, named } = match self.api.credential(who) {
            Ok(c) => c,
            Err(why) => {
                return json!({ "authenticated": false, "source": null, "using": using, "message": why });
            }
        };
        let mut out = json!({ "authenticated": true, "source": source.name(), "using": using });
        if source != Source::Login {
            out["key"] = json!(hanzo_api::key_prefix(&token));
            return out;
        }
        let claims = hanzo_api::claims(&token).unwrap_or(Value::Null);
        let claim = |k: &str| claims[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        // The key the CLI files it under: the one named, else its active row, else the claims'.
        let identity = named.clone().or_else(|| {
            let rows = self.api.identities().ok()?;
            rows.iter().find(|r| r["active"] == true).and_then(|r| r["key"].as_str().map(str::to_string))
        });
        let identity = identity.or_else(|| Some(format!("{}/{}", claim("owner")?, claim("name")?)));
        out["identity"] = json!(identity);
        out["email"] = json!(claim("email"));
        out["name"] = json!(claim("displayName").or_else(|| claim("name")));
        out["org"] = json!(claim("owner"));
        out["orgs"] = claims.get("orgs").cloned().unwrap_or_else(|| json!([]));
        out
    }

    // -- local hanzod ZAP dispatch --------

    async fn dispatch_local_node(
        &self,
        service: &str,
        action: &str,
        p: &Map<String, Value>,
        token: Option<&str>,
        org: Option<&str>,
    ) -> Value {
        let mut payload = p.clone();
        payload.remove("action");

        let route: Option<(&'static str, &'static str, bool)> = match (service, action) {
            ("node", "status") => Some(("GET", "/v1/node", false)),
            ("node", "health") => Some(("GET", "/healthz", false)),
            ("node", "worker") => Some(("GET", "/v1/hanzod/worker", false)),
            ("share", "get") => Some(("GET", "/v1/node/share-policy", false)),
            ("share", "set") => Some(("PUT", "/v1/node/share-policy", true)),
            ("contribution", "get") => Some(("GET", "/v1/node/contribute", false)),
            ("contribution", "set") => Some(("PUT", "/v1/node/contribute", true)),
            ("ledger", "status") => Some(("GET", "/v1/chain", false)),
            ("ledger", "start") => Some(("PUT", "/v1/chain", true)),
            ("ledger", "stop") => Some(("DELETE", "/v1/chain", false)),
            ("ledger", "stake") => Some(("POST", "/v1/chain/stake", true)),
            ("mine", "status") => Some(("GET", "/v1/node/mine", false)),
            ("mine", "start") => Some(("PUT", "/v1/node/mine", true)),
            ("mine", "stop") => Some(("DELETE", "/v1/node/mine", false)),
            _ => None,
        };

        let Some((method, path, has_body)) = route else {
            return envelope_err(
                "hanzo",
                action,
                "UNKNOWN_ACTION",
                format!(
                    "{service}: unknown action `{action}`. Verbs: {}",
                    local_verbs(service).iter().map(|v| v.0).collect::<Vec<_>>().join(", ")
                ),
            );
        };

        let body_val = if has_body {
            Some(Value::Object(payload))
        } else {
            None
        };

        match self.api.local_node_call(method, path, body_val.as_ref(), token, org).await {
            Ok(data) => envelope_ok("hanzo", action, data),
            Err(e) => envelope_err("hanzo", action, "UPSTREAM", e.to_string()),
        }
    }

}

/// One fleet operation over native binary `POST {base}/v1/zap` (`MethodMCP = 0x0021`,
/// when `base` uses `zap+pq://` or `HANZO_ZAP_TRANSPORT=1`) or `POST {base}/v1/mcp`
/// over the shared pooled HTTP/2 client: `Ok(Ok(result))`, or `Ok(Err(sentence))` when
/// the fleet refused. Plain `zap://` is rejected fail-closed.
pub(crate) async fn fleet(
    client: &reqwest::Client,
    base: &str,
    service: &str,
    op: &str,
    input: &Map<String, Value>,
    token: &str,
    org: Option<&str>,
) -> Result<std::result::Result<Value, String>> {
    let trimmed = base.trim();
    if trimmed.to_ascii_lowercase().starts_with("zap://") {
        return Err(anyhow::anyhow!(
            "fail-closed: plain zap:// is forbidden ({trimmed}); use zap+pq://"
        ));
    }
    let zap_override = crate::zap::configured_zap_endpoint();
    if let Some(ref ep) = zap_override {
        if ep.to_ascii_lowercase().starts_with("zap://") {
            return Err(anyhow::anyhow!(
                "fail-closed: plain zap:// is forbidden ({ep}); use zap+pq://"
            ));
        }
    }
    let use_zap = trimmed.to_ascii_lowercase().starts_with("zap+pq://")
        || zap_override.is_some()
        || std::env::var("HANZO_ZAP_TRANSPORT")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));

    let params = json!({
        "name": service,
        "arguments": { "op": op, "input": Value::Object(input.clone()) }
    });

    let text = if use_zap {
        let params_bytes = serde_json::to_vec(&params)?;
        let zap_target = zap_override.as_deref().unwrap_or(trimmed);
        let (status, body) = crate::zap::ZapClient::shared(zap_target)
            .call_mcp(token, org, "tools/call", &params_bytes)
            .await?;
        if status == 401 {
            return Ok(Err(hanzo_api::SIGNED_OUT_TEXT.to_string()));
        }
        String::from_utf8_lossy(&body).into_owned()
    } else {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": params,
        });
        let mut req = client
            .post(format!("{}/v1/mcp", trimmed.trim_end_matches('/')))
            .json(&body)
            .bearer_auth(token);
        if let Some(org) = org {
            req = req.header("X-Org-Id", org);
        }
        let resp = req.send().await?;
        if resp.status().as_u16() == 401 {
            return Ok(Err(hanzo_api::SIGNED_OUT_TEXT.to_string()));
        }
        resp.text().await?
    };

    let answer: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "error": { "message": text } }));
    if let Some(e) = answer.get("error") {
        return Ok(Err(e.get("message").and_then(Value::as_str).unwrap_or("refused").to_string()));
    }
    let result = answer.get("result").cloned().unwrap_or(answer);
    if result.get("isError").and_then(Value::as_bool).unwrap_or(false) {
        let msg = result
            .get("content")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|f| f.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("refused")
            .to_string();
        return Ok(Err(msg));
    }
    Ok(Ok(result))
}

/// An org slug, as it is sent in a header.
fn org_ok(org: &str) -> bool {
    org.len() <= 64 && org.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

#[cfg(test)]
#[path = "hanzo_tool_tests.rs"]
mod tests;
