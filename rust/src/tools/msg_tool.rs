//! `msg`: messages between the agents of one organization, through Hanzo Cloud.
//!
//! `schema/msg.json` defines the tool, its limits and the four operations it calls; the
//! TypeScript and Python servers do the same. The server knows who sends from the login, gives
//! each session its id and drops the ones that are gone. Locally there is only an outbox, for
//! a message the cloud could not be reached for.
//!
//! A message is delivered, not fetched: [`Seat::take`] runs beside a tool call and
//! [`put_first`] sets what came on its result. It is acknowledged when a later call arrives,
//! because a result that was cancelled or cut off was never seen.

use crate::hanzo_api::{HanzoApi, SIGNED_OUT_TEXT};
use crate::{Ctx, MCPTool, ToolResult};
use anyhow::Result;
use base64::Engine;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const SCHEMA: &str = include_str!("../../schema/msg.json");

/// How long one request to the cloud may take. A fetch runs beside a tool and holds nothing up.
const WAIT: Duration = Duration::from_secs(10);

fn schema() -> &'static Value {
    static DEFINITION: OnceLock<Value> = OnceLock::new();
    DEFINITION.get_or_init(|| serde_json::from_str(SCHEMA).expect("schema/msg.json is JSON"))
}

fn limit(name: &str) -> usize {
    schema()["limits"][name].as_u64().unwrap_or(0) as usize
}

/// Why an operation did not happen: a code and one sentence. `Away` is the one a message
/// waits out in the outbox.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    Args(String),
    SignedOut(String),
    Refused(String),
    Away(String),
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::Args(_) => "INVALID_ARGS",
            Refusal::SignedOut(_) => "SIGNED_OUT",
            Refusal::Refused(_) => "UPSTREAM",
            Refusal::Away(_) => "UNREACHABLE",
        }
    }

    pub fn message(&self) -> &str {
        let (Refusal::Args(m) | Refusal::SignedOut(m) | Refusal::Refused(m) | Refusal::Away(m)) = self;
        m
    }
}

/// What goes on one result: the block, the ids of the messages in it, and the refusals of
/// queued messages it reports.
pub struct Mail {
    pub block: String,
    pub ids: Vec<String>,
    pub failed: Vec<Value>,
}

/// The block for `messages`, with as many as fit its size (always one), the rest counted, and
/// for `failed`, the queued messages the cloud refused. Pure.
pub fn block(messages: &[Value], more: u64, failed: Vec<Value>) -> Option<Mail> {
    let mut carried = Vec::new();
    let mut size = 0;
    for m in messages {
        size += m.to_string().len();
        if !carried.is_empty() && size > limit("block") {
            break;
        }
        carried.push(m.clone());
    }
    if carried.is_empty() && failed.is_empty() {
        return None;
    }
    let ids = carried.iter().filter_map(|m| m["messageId"].as_str().map(String::from)).collect();
    let more = more + (messages.len() - carried.len()) as u64;
    let mut body = json!({ "notice": schema()["notice"], "messages": carried, "more": more });
    if !failed.is_empty() {
        body["failed"] = json!(failed);
    }
    Some(Mail { block: json!({ "msg": body }).to_string(), ids, failed })
}

/// Set the block as the first content block of an MCP result. The result's own blocks are not
/// rewritten.
pub fn put_first(result: &mut Value, block: String) {
    if let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) {
        content.insert(0, json!({ "type": "text", "text": block }));
    }
}

#[derive(Default)]
struct State {
    /// The MCP client's name, set once a stdio client connects.
    client: Option<String>,
    /// This session's id, as the cloud gave it.
    id: Option<String>,
    /// Ids on results written out, to acknowledge with the next ask.
    shown: BTreeSet<String>,
    asked: Option<Instant>,
    asking: bool,
    /// Fetched and not yet on a result.
    messages: Vec<Value>,
    more: u64,
    failed: Vec<Value>,
}

/// This process's session.
pub struct Seat {
    outbox: PathBuf,
    every: Duration,
    state: Mutex<State>,
}

/// The seat of this process, its outbox under `~/.hanzo/msg`.
pub fn seat() -> &'static Seat {
    static SEAT: OnceLock<Seat> = OnceLock::new();
    SEAT.get_or_init(|| {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Seat::new(home.join(".hanzo").join("msg").join("outbox"), Duration::from_millis(limit("every") as u64))
    })
}

/// The login's token, kept until it expires rather than asked of the CLI on every request. A
/// sign-out or a change of identity therefore takes effect when it does.
static TOKEN: Mutex<Option<(String, u64)>> = Mutex::new(None);

/// When `token` stops being used: half a minute before its `exp`, or in a minute without one.
fn until(token: &str, now: u64) -> u64 {
    token
        .split('.')
        .nth(1)
        .and_then(|p| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p).ok())
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .and_then(|claims| claims["exp"].as_u64())
        .map_or(now + 60, |exp| exp.saturating_sub(30))
}

fn token(api: &HanzoApi) -> Result<String, Refusal> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut held = TOKEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((token, until)) = held.as_ref() {
        if now < *until {
            return Ok(token.clone());
        }
    }
    let token = api.require_key().map_err(Refusal::SignedOut)?;
    *held = Some((token.clone(), until(&token, now)));
    Ok(token)
}

/// One request to Hanzo Cloud, as the signed-in person.
pub(crate) async fn cloud(method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, Refusal> {
    static HTTP: OnceLock<reqwest::Client> = OnceLock::new();
    let api = HanzoApi::from_env();
    let url = format!("{}{path}", api.base().trim_end_matches('/').trim_end_matches("/v1"));
    let mut request = HTTP.get_or_init(reqwest::Client::new).request(method, url).bearer_auth(token(&api)?).timeout(WAIT);
    if let Ok(org) = std::env::var("HANZO_ORG") {
        if !org.trim().is_empty() {
            request = request.header("X-Org-Id", org.trim());
        }
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let away = |why: String| Refusal::Away(format!("Hanzo Cloud could not be reached: {why}."));
    let response = request.send().await.map_err(|e| away(e.to_string()))?;
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|e| away(e.to_string()))?;
    match status {
        200..=299 => serde_json::from_str(&text).map_err(|_| Refusal::Refused(format!("{status}: not JSON"))),
        401 => {
            *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
            Err(Refusal::SignedOut(SIGNED_OUT_TEXT.to_string()))
        }
        500.. => Err(away(status.to_string())),
        _ => Err(Refusal::Refused(format!("{status}: {}", text.chars().take(200).collect::<String>()))),
    }
}

/// Write by create-then-rename, readable by the owner alone.
fn keep(dir: &Path, id: &str, record: &Value) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let tmp = dir.join(format!(".{id}"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&tmp)?.write_all(record.to_string().as_bytes())?;
    fs::rename(tmp, dir.join(format!("{id}.json")))
}

/// The messages waiting to be sent, oldest first.
fn waiting(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    found.sort();
    found
}

/// An id that sorts by time, by which the server keeps a repeated send one message.
fn message_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut b = [0u8; 8];
    let _ = getrandom::getrandom(&mut b);
    format!("{now:013}-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

impl Seat {
    pub fn new(outbox: PathBuf, every: Duration) -> Self {
        Self { outbox, every, state: Mutex::default() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A stdio client connected: this process has one reader, so it may have a mailbox.
    pub fn connect(&self, client: &str) {
        self.state().client = Some(client.split('@').next().unwrap_or("").to_string());
    }

    fn connected(&self) -> bool {
        self.state().client.is_some()
    }

    /// This session's id, entering the directory on the first ask.
    pub async fn join(&self) -> Result<String, Refusal> {
        let (id, client) = {
            let state = self.state();
            (state.id.clone(), state.client.clone())
        };
        if let Some(id) = id {
            return Ok(id);
        }
        let Some(kind) = client else {
            return Err(Refusal::Refused("msg works over stdio, where a mailbox has one reader.".into()));
        };
        let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
        let folder = cwd.rsplit(['/', '\\']).next().filter(|f| !f.is_empty()).unwrap_or("root");
        let kind = if kind.is_empty() { "agent".to_string() } else { kind };
        let body = json!({ "name": format!("{folder}-{kind}"), "kind": kind, "cwd": cwd });
        let answer = cloud(reqwest::Method::POST, "/v1/msg/join", Some(body)).await?;
        let Some(id) = answer["id"].as_str() else {
            return Err(Refusal::Refused("the cloud gave this session no id.".into()));
        };
        self.state().id = Some(id.to_string());
        Ok(id.to_string())
    }

    pub fn id(&self) -> Option<String> {
        self.state().id.clone()
    }

    /// A result carrying these was written out.
    pub fn shown(&self, ids: impl IntoIterator<Item = String>) {
        self.state().shown.extend(ids);
    }

    /// A result was not written out: what it reported is reported again.
    pub fn unsent(&self, failed: Vec<Value>) {
        self.state().failed.extend(failed);
    }

    /// Whether this tool call is to ask for messages, and with what to acknowledge: at most
    /// once in `every`, one ask at a time, and none while some still wait for a result.
    pub fn due(&self) -> Option<Vec<String>> {
        let mut state = self.state();
        let recently = state.asked.is_some_and(|t| t.elapsed() < self.every);
        if state.client.is_none() || state.asking || recently || !state.messages.is_empty() {
            return None;
        }
        state.asking = true;
        state.asked = Some(Instant::now());
        Some(std::mem::take(&mut state.shown).into_iter().collect())
    }

    /// Ask, as [`Seat::due`] allowed. Nothing waits on this: what it finds goes on a result.
    pub async fn fetch(&self, ack: Vec<String>) {
        let found = async {
            let session = self.join().await?;
            self.flush(&session).await?;
            let body = json!({ "session": session, "ack": ack, "bytes": limit("block") });
            cloud(reqwest::Method::POST, "/v1/msg/take", Some(body)).await
        }
        .await;
        let mut state = self.state();
        state.asking = false;
        match found {
            Ok(mut answer) => {
                state.more = answer["more"].as_u64().unwrap_or(0);
                state.messages = answer["messages"].as_array_mut().map(std::mem::take).unwrap_or_default();
            }
            Err(_) => state.shown.extend(ack),
        }
    }

    /// What has arrived, for the result at hand. Messages that do not fit are not
    /// acknowledged, so the cloud gives them again.
    pub fn carry(&self) -> Option<Mail> {
        let (messages, more, failed) = {
            let mut state = self.state();
            let more = std::mem::take(&mut state.more);
            (std::mem::take(&mut state.messages), more, std::mem::take(&mut state.failed))
        };
        block(&messages, more, failed)
    }

    /// The outbox of this session's name, so that a restart finds what it queued.
    fn outbox(&self) -> PathBuf {
        let client = self.state().client.clone().unwrap_or_default();
        let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
        let name: String = format!("{}-{client}", cwd.rsplit(['/', '\\']).next().unwrap_or(""))
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
            .take(64)
            .collect();
        self.outbox.join(name)
    }

    /// Send what waits in the outbox, oldest first, until the cloud is away. One it refuses is
    /// reported to the sender on a result.
    async fn flush(&self, session: &str) -> Result<(), Refusal> {
        for path in waiting(&self.outbox()) {
            let Some(mut record) = fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            else {
                continue;
            };
            record["session"] = json!(session);
            match cloud(reqwest::Method::POST, "/v1/msg/send", Some(record.clone())).await {
                Ok(_) => {}
                Err(e @ (Refusal::Away(_) | Refusal::SignedOut(_))) => return Err(e),
                Err(e) => self.state().failed.push(
                    json!({ "messageId": record["messageId"], "to": record["to"], "error": e.message() }),
                ),
            }
            let _ = fs::remove_file(path);
        }
        Ok(())
    }

    async fn act(&self, args: &Value) -> Result<Value, Refusal> {
        if !self.connected() {
            return Err(Refusal::Refused("msg works over stdio, where a mailbox has one reader.".into()));
        }
        if args.get("to").is_none() && args.get("body").is_none() {
            let me = self.join().await?;
            let mut answer = cloud(reqwest::Method::GET, "/v1/msg/who", None).await?;
            answer["self"] = json!(me);
            return Ok(answer);
        }
        let text = |key: &str, max: usize| match args.get(key).and_then(Value::as_str) {
            Some(s) if !s.is_empty() && s.len() <= max => Ok(s.to_string()),
            _ => Err(Refusal::Args(format!("{key} must be 1 to {max} bytes."))),
        };
        let (to, body) = (text("to", limit("to"))?, text("body", limit("body"))?);
        let id = message_id();
        let record = json!({ "messageId": id, "to": to, "body": body });
        let sent = async {
            let session = self.join().await?;
            self.flush(&session).await?;
            let mut request = record.clone();
            request["session"] = json!(session);
            cloud(reqwest::Method::POST, "/v1/msg/send", Some(request)).await
        };
        match sent.await {
            Err(Refusal::Away(why)) => {
                let outbox = self.outbox();
                if waiting(&outbox).len() >= limit("outbox") {
                    return Err(Refusal::Away(format!("{why} The outbox is full.")));
                }
                keep(&outbox, &id, &record)
                    .map_err(|e| Refusal::Away(format!("{why} It could not be kept either: {e}.")))?;
                Ok(json!({ "messageId": id, "to": to, "queued": true }))
            }
            done => done,
        }
    }

    /// One `msg` call, answered in the shared `{ok,data,error,meta}` envelope.
    pub async fn call(&self, args: &Value) -> Value {
        match self.act(args).await {
            Ok(data) => json!({ "ok": true, "data": data, "error": null, "meta": { "tool": "msg" } }),
            Err(e) => json!({
                "ok": false, "data": null,
                "error": { "code": e.code(), "message": e.message() }, "meta": { "tool": "msg" }
            }),
        }
    }
}

#[derive(Default)]
pub struct MsgTool;

impl MsgTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl MCPTool for MsgTool {
    fn name(&self) -> &str {
        "msg"
    }

    fn description(&self) -> &str {
        schema()["description"].as_str().unwrap_or("")
    }

    fn parameters(&self) -> Value {
        schema()["inputSchema"].clone()
    }

    async fn execute(&self, params: Value) -> Result<ToolResult> {
        Ok(ToolResult::ok(seat().call(&params).await))
    }

    async fn execute_with(&self, params: Value, _ctx: &Ctx) -> Result<ToolResult> {
        self.execute(params).await
    }
}
