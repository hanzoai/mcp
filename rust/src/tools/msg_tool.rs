//! `msg`: messages between the agents of one organization, on Hanzo Cloud's bus (`/v1/mq`).
//!
//! `schema/msg.json` defines the tool, its limits and its two streams; the TypeScript and Python
//! servers do the same. `here.<id>` is a session's card: where it runs and which jobs it has. It
//! is renewed while the session works, and the bus drops it an hour after. `msg.<id>` and
//! `msg.all` are messages. The bus keeps each organization's streams apart; within one, `from` is
//! what the sender said.
//!
//! A message is delivered, not fetched: [`Seat::fetch`] runs beside a tool call and [`put_first`]
//! sets what came on its result. The place in the stream moves on once that result was written
//! out, because a result that was cancelled was never seen.
//!
//! From a shell (`hanzo-mcp msg` and `jobs`) the sender is the signed-in person, not a session:
//! the id the apps give them, and no card.

use crate::hanzo_api::{claims, set_using, HanzoApi, SIGNED_OUT_TEXT};
use crate::{Ctx, MCPTool, ToolResult};
use anyhow::Result;
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;

const SCHEMA: &str = include_str!("../../schema/msg.json");

/// How long one request to the cloud may take. A fetch runs beside a tool and holds nothing up.
const WAIT: Duration = Duration::from_secs(10);

fn schema() -> &'static Value {
    static DEFINITION: OnceLock<Value> = OnceLock::new();
    DEFINITION.get_or_init(|| serde_json::from_str(SCHEMA).expect("schema/msg.json is JSON"))
}

/// What every agent is told as it connects: that it is not the only one here.
pub(crate) fn instructions() -> &'static str {
    schema()["instructions"].as_str().unwrap_or("")
}

fn limit(name: &str) -> usize {
    schema()["limits"][name].as_u64().unwrap_or(0) as usize
}

/// Why an operation did not happen: a code and one sentence.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    Args(String),
    SignedOut(String),
    Missing(String),
    Conflict(String),
    Refused(String),
    Away(String),
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::Args(_) => "INVALID_ARGS",
            Refusal::SignedOut(_) => "SIGNED_OUT",
            Refusal::Missing(_) => "NOT_FOUND",
            Refusal::Conflict(_) => "CONFLICT",
            Refusal::Refused(_) => "UPSTREAM",
            Refusal::Away(_) => "UNREACHABLE",
        }
    }

    pub fn message(&self) -> &str {
        let (Refusal::Args(m)
        | Refusal::SignedOut(m)
        | Refusal::Missing(m)
        | Refusal::Conflict(m)
        | Refusal::Refused(m)
        | Refusal::Away(m)) = self;
        m
    }
}

/// What a tool answers, or why it did not, in the envelope every tool shares.
pub(crate) fn envelope(tool: &str, answer: Result<Value, Refusal>) -> Value {
    match answer {
        Ok(data) => json!({ "ok": true, "data": data, "error": null, "meta": { "tool": tool } }),
        Err(e) => json!({
            "ok": false, "data": null,
            "error": { "code": e.code(), "message": e.message() }, "meta": { "tool": tool }
        }),
    }
}

/// Set the block as the first content block of an MCP result. The result's own blocks are not
/// rewritten.
pub fn put_first(result: &mut Value, block: String) {
    if let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) {
        content.insert(0, json!({ "type": "text", "text": block }));
    }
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
    let token = api.credential(None).map_err(Refusal::SignedOut)?.token;
    *held = Some((token.clone(), until(&token, now)));
    Ok(token)
}

/// `HANZO_ORG`: an organization, or `owner/name`.
fn named() -> Option<String> {
    std::env::var("HANZO_ORG").ok().map(|org| org.trim().to_string()).filter(|org| !org.is_empty())
}

async fn request(method: Method, path: &str, body: Option<&Value>) -> Result<Value, Refusal> {
    static HTTP: OnceLock<reqwest::Client> = OnceLock::new();
    let api = HanzoApi::from_env();
    let url = format!("{}{path}", api.base().trim_end_matches('/').trim_end_matches("/v1"));
    let mut request = HTTP.get_or_init(reqwest::Client::new).request(method, url).bearer_auth(token(&api)?).timeout(WAIT);
    if let Some(named) = named() {
        // `owner/name` picks a login; the organization is its owner.
        request = request.header("X-Org-Id", named.split('/').next().unwrap_or_default());
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let away = |why: String| Refusal::Away(format!("Hanzo Cloud could not be reached: {why}."));
    let response = request.send().await.map_err(|e| away(e.to_string()))?;
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|e| away(e.to_string()))?;
    let why = || format!("{status}: {}", text.chars().take(200).collect::<String>());
    match status {
        200..=299 if text.trim().is_empty() => Ok(Value::Null),
        200..=299 => serde_json::from_str(&text).map_err(|_| Refusal::Refused(format!("{status}: not JSON"))),
        401 => {
            *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
            Err(Refusal::SignedOut(SIGNED_OUT_TEXT.to_string()))
        }
        404 => Err(Refusal::Missing(why())),
        409 => Err(Refusal::Conflict(why())),
        500.. => Err(away(status.to_string())),
        _ => Err(Refusal::Refused(why())),
    }
}

/// One request to Hanzo Cloud, as the signed-in person. It is repeated once when the cloud does
/// not answer, unless `once`: then a second one would not do the same as the first.
pub(crate) async fn cloud(method: Method, path: &str, body: Option<Value>, once: bool) -> Result<Value, Refusal> {
    match request(method.clone(), path, body.as_ref()).await {
        Err(Refusal::Away(_)) if !once => {
            tokio::time::sleep(Duration::from_millis(500)).await;
            request(method, path, body.as_ref()).await
        }
        done => done,
    }
}

pub(crate) fn random(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The sender id of a person: from the IAM subject, as the apps make it (`personId`). Pure.
pub fn person_id(user: &str) -> String {
    // FNV-1a, 32 bit: short and stable; not a secret.
    let hash = user.bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    format!("person-{hash:08x}")
}

/// Whether `id` is a person's, as [`person_id`] makes it. Pure.
pub(crate) fn is_person(id: &str) -> bool {
    let hex = |s: &str| s.len() == 8 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    id.strip_prefix("person-").is_some_and(hex)
}

/// Make this process the signed-in person's, for a command typed in a shell. Its id.
pub(crate) async fn sign_in() -> Result<&'static str, Refusal> {
    // The token is then that organization's login, whatever the CLI would pick by itself.
    set_using(named());
    let subject = claims(&token(&HanzoApi::from_env())?).and_then(|c| c["sub"].as_str().map(person_id));
    let Some(id) = subject else {
        let why = "an API key names no person: unset it and run `hanzo auth login`.";
        return Err(Refusal::SignedOut(why.into()));
    };
    // Already set: this process is this person.
    let _ = seat().id.set(id);
    seat().join().await
}

/// One line of tab-separated fields, for grep and cut. A peer's text stays text: no control
/// character reaches the terminal.
pub fn line(fields: &[&str]) -> String {
    let plain = |f: &&str| f.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>();
    fields.iter().map(plain).collect::<Vec<_>>().join("\t") + "\n"
}

/// `hanzo-mcp msg`: who is here and the person's newest messages, or with `to` send `text`.
pub async fn shell(to: Option<&str>, text: &[String]) -> Result<String, Refusal> {
    let me = sign_in().await?;
    if let Some(to) = to {
        let sent = seat().act(&json!({ "to": to, "body": text.join(" ") })).await?;
        return Ok(line(&["sent", sent["to"].as_str().unwrap_or("")]));
    }
    let (here, mut messages) = tokio::try_join!(who(), all("msg"))?;
    messages.retain(|m| {
        let said = m.data["body"].as_str().is_some_and(|body| !body.is_empty());
        said && (m.name == me || m.name == "all" || m.data["from"] == me)
    });
    let mut out: String = here
        .iter()
        .filter(|p| p.id != me)
        .map(|p| line(&["here", &p.id, &p.kind, &p.host, &p.cwd, &p.jobs.join(","), &p.seen]))
        .collect();
    for m in &messages[messages.len().saturating_sub(limit("page"))..] {
        let (from, body) = (m.data["from"].as_str().unwrap_or(""), m.data["body"].as_str().unwrap_or(""));
        out += &line(&["msg", &m.at, from, &m.name, body]);
    }
    Ok(out)
}

/// One record of a stream: whom it is to, or whose card it is, and what it says.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub seq: u64,
    pub at: String,
    pub data: Value,
}

/// Make the streams. Making one that is there changes nothing.
async fn make() -> Result<(), Refusal> {
    for stream in schema()["streams"].as_object().into_iter().flat_map(|s| s.values()) {
        cloud(Method::POST, "/v1/mq/stream", Some(stream.clone()), false).await?;
    }
    Ok(())
}

/// Put a record on a stream. Its id makes a repeated one the same record.
async fn publish(stream: &str, name: &str, data: Value) -> Result<(), Refusal> {
    let data = data.to_string();
    // The bus counts the headers too.
    let most = schema()["streams"][stream]["max_msg_size"].as_u64().unwrap_or(0) as usize - 256;
    if data.len() > most {
        return Err(Refusal::Args(format!("that is more than {most} bytes once encoded.")));
    }
    let record = json!({
        "subject": format!("{stream}.{name}"), "data": data, "headers": { "Nats-Msg-Id": random(8) }
    });
    let kept = |receipt: Value| receipt["stream"].as_str().is_some_and(|s| !s.is_empty());
    if kept(cloud(Method::POST, "/v1/mq/publish", Some(record.clone()), false).await?) {
        return Ok(());
    }
    // Nothing keeps this subject yet.
    make().await?;
    if kept(cloud(Method::POST, "/v1/mq/publish", Some(record), false).await?) {
        return Ok(());
    }
    Err(Refusal::Away("the bus did not keep it.".into()))
}

/// One page of a stream from `seq` on, oldest first.
async fn read(stream: &str, seq: u64) -> Result<Vec<Entry>, Refusal> {
    let page = limit("page");
    let path = format!("/v1/mq/stream/{stream}/message?next_by_subject={stream}.*&seq={seq}&limit={page}");
    let found = match cloud(Method::GET, &path, None, false).await {
        Err(Refusal::Missing(_)) => {
            make().await?;
            return Ok(Vec::new());
        }
        found => found?,
    };
    let entry = |m: &Value| Entry {
        name: m["subject"].as_str().unwrap_or("").chars().skip(stream.len() + 1).collect(),
        seq: m["sequence"].as_u64().unwrap_or(0),
        at: m["timestamp"].as_str().unwrap_or("").to_string(),
        // What is not ours has no fields and is passed over.
        data: base64::engine::general_purpose::STANDARD
            .decode(m["data"].as_str().unwrap_or(""))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or(Value::Null),
    };
    Ok(found["messages"].as_array().into_iter().flatten().map(entry).collect())
}

/// Every record a stream keeps, oldest first.
async fn all(stream: &str) -> Result<Vec<Entry>, Refusal> {
    let mut records: Vec<Entry> = Vec::new();
    loop {
        let page = read(stream, records.last().map_or(1, |last| last.seq + 1)).await?;
        let full = page.len() == limit("page");
        records.extend(page);
        if !full {
            return Ok(records);
        }
    }
}

/// A session that is here.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Peer {
    pub id: String,
    pub kind: String,
    pub host: String,
    pub cwd: String,
    pub jobs: Vec<String>,
    pub seen: String,
}

/// The sessions that are here, the latest heard from first.
pub(crate) async fn who() -> Result<Vec<Peer>, Refusal> {
    let mut peers = BTreeMap::new();
    for e in all("here").await? {
        let text = |key: &str| e.data[key].as_str().unwrap_or("").to_string();
        let jobs = e.data["jobs"].as_array().into_iter().flatten().filter_map(|j| j.as_str().map(String::from)).collect();
        let peer = Peer {
            id: e.name.clone(), kind: text("kind"), host: text("host"), cwd: text("cwd"), jobs, seen: e.at.clone(),
        };
        peers.insert(e.name.clone(), peer);
    }
    let mut here: Vec<Peer> = peers.into_values().collect();
    here.sort_by(|a, b| b.seen.cmp(&a.seen));
    Ok(here)
}

/// The one of `ids` that `to` names: itself, or the only one it is the start of. A person keeps
/// one id and reads later, so a person need not be here. Pure.
pub fn resolve(to: &str, ids: &[String]) -> Result<String, Refusal> {
    if to == "all" || ids.iter().any(|id| id == to) || is_person(to) {
        return Ok(to.to_string());
    }
    let fits: Vec<&String> = ids.iter().filter(|id| id.starts_with(to)).collect();
    let names = |ids: Vec<&String>| ids.into_iter().map(String::as_str).collect::<Vec<_>>().join(", ");
    match fits.as_slice() {
        [one] => Ok(one.to_string()),
        [] => {
            let here = if ids.is_empty() { "nobody else".to_string() } else { names(ids.iter().collect()) };
            Err(Refusal::Missing(format!("nobody here is called {to}. Here: {here}.")))
        }
        _ => Err(Refusal::Args(format!("{to} could be {}.", names(fits.clone())))),
    }
}

/// What goes on one result: the block, and the place in the stream after the last message in it.
#[derive(Debug)]
pub struct Mail {
    pub block: String,
    pub next: u64,
}

/// The block for `messages`, with as many as fit its size (always one) and the rest counted. Pure.
pub fn block(messages: &[Entry]) -> Option<Mail> {
    let mut carried = Vec::new();
    let mut size = 0;
    for m in messages {
        let mut message = json!({ "from": m.data["from"], "body": m.data["body"], "at": m.at });
        if m.name == "all" {
            message["to"] = json!("all");
        }
        size += message.to_string().len();
        if !carried.is_empty() && size > limit("block") {
            break;
        }
        carried.push(message);
    }
    let next = messages.get(carried.len().checked_sub(1)?)?.seq + 1;
    let more = messages.len() - carried.len();
    let msg = json!({ "notice": schema()["notice"], "messages": carried, "more": more });
    Some(Mail { block: json!({ "msg": msg }).to_string(), next })
}

#[derive(Default)]
struct State {
    /// The MCP client's name, set once a stdio client connects.
    client: Option<String>,
    /// The place in the stream: everything before it was shown or was not for this session.
    next: u64,
    asked: Option<Instant>,
    /// When the card and the leases were last renewed; none when that is due with the next ask.
    renewed: Option<Instant>,
    /// Read and not yet on a result.
    messages: Vec<Entry>,
    /// The jobs this session has, each with its lease as the queue gave it.
    jobs: BTreeMap<String, Value>,
}

/// This process's session.
pub struct Seat {
    every: Duration,
    id: OnceCell<String>,
    /// Held while reading, so that there is one read at a time.
    reading: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

/// The seat of this process.
pub fn seat() -> &'static Seat {
    static SEAT: OnceLock<Seat> = OnceLock::new();
    SEAT.get_or_init(|| Seat::new(Duration::from_millis(limit("every") as u64)))
}

impl Seat {
    pub fn new(every: Duration) -> Self {
        Self { every, id: OnceCell::new(), reading: tokio::sync::Mutex::default(), state: Mutex::default() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A stdio client connected: this process has one reader, so messages can reach it.
    pub fn connect(&self, client: &str) {
        self.state().client = Some(client.split('@').next().unwrap_or("").to_string());
    }

    /// This session's id, entering the directory on the first ask.
    pub async fn join(&self) -> Result<&str, Refusal> {
        self.id.get_or_try_init(|| self.enter()).await.map(String::as_str)
    }

    async fn enter(&self) -> Result<String, Refusal> {
        let Some(client) = self.state().client.clone() else {
            return Err(Refusal::Refused("msg and jobs work over stdio, where a session has one reader.".into()));
        };
        let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
        let folder = cwd.rsplit(['/', '\\']).next().filter(|f| !f.is_empty()).unwrap_or("root");
        let kind = if client.is_empty() { "agent" } else { client.as_str() };
        let letters: String = format!("{folder}-{kind}")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
            .collect();
        let name = letters.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
        let id = format!("{}-{}", name.chars().take(48).collect::<String>(), random(2));
        let last = match cloud(Method::GET, "/v1/mq/stream/msg", None, false).await {
            Err(Refusal::Missing(_)) => {
                make().await?;
                0
            }
            stream => stream?["state"]["last_seq"].as_u64().unwrap_or(0),
        };
        self.state().next = last + 1;
        self.card(&id).await?;
        self.state().renewed = Some(Instant::now());
        Ok(id)
    }

    /// Say where this session is and what it has. The latest card counts; older ones are dropped.
    async fn card(&self, id: &str) -> Result<(), Refusal> {
        let card = {
            let state = self.state();
            // A person in a shell has no card: only a connected session does.
            let Some(client) = state.client.clone() else { return Ok(()) };
            let kind = if client.is_empty() { "agent".into() } else { client };
            let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
            let host = super::attribution::detect_hostname().unwrap_or_default();
            let jobs: Vec<String> = state.jobs.keys().cloned().collect();
            json!({ "kind": kind, "host": host, "cwd": cwd, "jobs": jobs })
        };
        publish("here", id, card).await?;
        let older = json!({ "filter": format!("here.{id}"), "keep": 1 });
        let _ = cloud(Method::POST, "/v1/mq/stream/here/purge", Some(older), false).await;
        Ok(())
    }

    /// Renew the leases of this session's jobs and its card.
    async fn renew(&self, id: &str) -> Result<(), Refusal> {
        let held = {
            let mut state = self.state();
            state.renewed = Some(Instant::now());
            state.jobs.clone()
        };
        for (job, lease) in held {
            let path = format!("/v1/flows/engine/activities/{job}/{job}/heartbeat");
            // It ran out and the queue gave the job to another.
            if let Err(Refusal::Conflict(_) | Refusal::Missing(_)) = cloud(Method::POST, &path, Some(lease), false).await {
                self.state().jobs.remove(&job);
            }
        }
        self.card(id).await
    }

    /// This session has the job, or with no lease no longer has it, and its card says so. A card
    /// that could not be written is written again with the next ask.
    pub(crate) async fn has(&self, job: &str, lease: Option<Value>) -> Result<(), Refusal> {
        match lease {
            Some(lease) => self.state().jobs.insert(job.to_string(), lease),
            None => self.state().jobs.remove(job),
        };
        let id = self.join().await?;
        let written = self.card(id).await;
        if written.is_err() {
            self.state().renewed = None;
        }
        written
    }

    /// The result that carried messages up to `next` was written out.
    pub fn shown(&self, next: u64) {
        let mut state = self.state();
        state.next = state.next.max(next);
    }

    /// Whether this tool call is to read what came: at most once in `every`, and not while some
    /// still waits for a result.
    pub fn due(&self) -> bool {
        let mut state = self.state();
        let recently = state.asked.is_some_and(|t| t.elapsed() < self.every);
        if state.client.is_none() || recently || !state.messages.is_empty() {
            return false;
        }
        state.asked = Some(Instant::now());
        true
    }

    /// Read what came. A tool does not wait on this: what it finds goes on a result.
    pub async fn fetch(&self) -> Result<(), Refusal> {
        let _one = self.reading.lock().await;
        let id = self.join().await?;
        let stale = self.state().renewed.is_none_or(|t| t.elapsed().as_millis() > limit("card") as u128);
        if stale {
            self.renew(id).await?;
        }
        loop {
            let next = self.state().next;
            let page = read("msg", next).await?;
            // What this read from there was shown meanwhile.
            if self.state().next != next {
                continue;
            }
            let (count, last) = (page.len(), page.last().map(|m| m.seq));
            let mine: Vec<Entry> = page
                .into_iter()
                .filter(|m| (m.name == id || m.name == "all") && m.data["from"] != id && m.data["body"].is_string())
                .collect();
            if !mine.is_empty() {
                self.state().messages = mine;
                return Ok(());
            }
            if let Some(last) = last {
                self.shown(last + 1);
            }
            if count < limit("page") {
                return Ok(());
            }
        }
    }

    /// What has arrived, for the result at hand. What does not fit is read again.
    pub fn carry(&self) -> Option<Mail> {
        let messages = std::mem::take(&mut self.state().messages);
        block(&messages)
    }

    async fn act(&self, args: &Value) -> Result<Value, Refusal> {
        let given = |key: &str| args.get(key).is_some_and(|v| !v.is_null());
        let me = self.join().await?;
        if !given("to") && !given("body") {
            let (here, _) = tokio::join!(who(), self.fetch());
            return Ok(json!({ "self": me, "who": here? }));
        }
        let text = |key: &str| match args.get(key).and_then(Value::as_str) {
            Some(s) if !s.is_empty() && s.len() <= limit(key) => Ok(s.to_string()),
            _ => Err(Refusal::Args(format!("{key} must be 1 to {} bytes.", limit(key)))),
        };
        let (name, body) = (text("to")?, text("body")?);
        let others: Vec<String> = who().await?.into_iter().map(|p| p.id).filter(|id| id != me).collect();
        let to = resolve(&name, &others)?;
        publish("msg", &to, json!({ "from": me, "body": body })).await?;
        Ok(json!({ "from": me, "to": to }))
    }

    /// One `msg` call, answered in the shared `{ok,data,error,meta}` envelope.
    pub async fn call(&self, args: &Value) -> Value {
        envelope("msg", self.act(args).await)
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
