//! `msg`: messages between the agent sessions of one user on one computer.
//!
//! `schema/msg.json` defines the tool, its limits and its files; the TypeScript and Python
//! servers read and write the same ones. The local ZAP router forwards only to a node that is
//! on it and hanzod has no message route, so neither can hold a message for a peer that is
//! away: messages are files, behind [`Store`].
//!
//! What each part does not know:
//! - [`Address`] does not know who is running.
//! - [`route`] does not know how a message is stored.
//! - [`Message`] does not know whether it was read.
//! - [`Store`] does not know what a tool call or a task is.

use crate::{Ctx, MCPTool, ToolResult};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const SCHEMA: &str = include_str!("../../schema/msg.json");

fn schema() -> &'static Value {
    static DEFINITION: OnceLock<Value> = OnceLock::new();
    DEFINITION.get_or_init(|| serde_json::from_str(SCHEMA).expect("schema/msg.json is JSON"))
}

fn limit(name: &str) -> u64 {
    schema()["limits"][name].as_u64().unwrap_or(0)
}

/// Why an operation did not happen: a code and one sentence.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
}

fn refuse<T>(code: &'static str, message: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal { code, message: message.into() })
}

impl From<io::Error> for Refusal {
    fn from(e: io::Error) -> Self {
        Refusal { code: "IO", message: format!("the message store failed: {e}.") }
    }
}

fn word(s: &str, max: usize, underscore: bool) -> bool {
    let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= max
        && plain(b[0])
        && b.iter().all(|&c| plain(c) || c == b'-' || (underscore && c == b'_'))
}

fn is_name(s: &str) -> bool {
    word(s, 48, true)
}

fn is_host(s: &str) -> bool {
    word(s, 63, false)
}

fn is_id(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn is_task(s: &str) -> bool {
    let Some((key, number)) = s.split_once('-') else { return false };
    (1..=10).contains(&key.len())
        && key.as_bytes()[0].is_ascii_uppercase()
        && key.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && (1..=9).contains(&number.len())
        && number.bytes().all(|c| c.is_ascii_digit())
}

fn is_message_id(s: &str) -> bool {
    s.split_once('-').is_some_and(|(time, id)| {
        time.len() == 13 && time.bytes().all(|c| c.is_ascii_digit()) && is_id(id)
    })
}

/// A string that passed its check. Only [`Checked::parse`] makes one.
macro_rules! checked {
    ($name:ident, $check:expr, $what:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub fn parse(s: &str) -> Result<Self, Refusal> {
                let check: fn(&str) -> bool = $check;
                if check(s) {
                    Ok(Self(s.to_string()))
                } else {
                    refuse("INVALID_ARGS", concat!("that is not ", $what, "."))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = String;
            fn try_from(s: String) -> Result<Self, String> {
                Self::parse(&s).map_err(|r| r.message)
            }
        }

        impl From<$name> for String {
            fn from(v: $name) -> String {
                v.0
            }
        }
    };
}

checked!(Name, is_name, "a session name");
checked!(Id, is_id, "a session id");
checked!(Target, |s| is_name(s) || is_id(s), "a session name or id");
checked!(MessageId, is_message_id, "a message id");

/// The text of a message: not empty, within the limit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Body(String);

impl Body {
    pub fn parse(s: &str) -> Result<Self, Refusal> {
        let max = limit("body");
        if s.is_empty() || s.len() as u64 > max {
            return refuse("INVALID_ARGS", format!("body must be 1 to {max} bytes."));
        }
        Ok(Self(s.to_string()))
    }
}

impl TryFrom<String> for Body {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Body::parse(&s).map_err(|r| r.message)
    }
}

impl From<Body> for String {
    fn from(b: Body) -> String {
        b.0
    }
}

/// Where a message is to go, as the sender wrote it.
#[derive(Debug, Clone, PartialEq)]
pub enum Address {
    Id(Id),
    Name(Name),
    At(Name, String),
    /// A task's key. Messages to one need the task engine.
    Task(String),
}

impl Address {
    pub fn parse(s: &str) -> Result<Self, Refusal> {
        if is_task(s) {
            return Ok(Address::Task(s.to_string()));
        }
        if let Some((name, host)) = s.split_once('@') {
            if !is_host(host) {
                return refuse("INVALID_ARGS", "that is not a host name.");
            }
            return Ok(Address::At(Name::parse(name)?, host.to_string()));
        }
        match Id::parse(s) {
            Ok(id) => Ok(Address::Id(id)),
            Err(_) => Name::parse(s).map(Address::Name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Busy,
    Idle,
}

/// How the sender runs. MCP tells a server nothing about it, so there is one answer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Unknown,
}

/// One session in the directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub name: Name,
    pub id: Id,
    pub kind: Name,
    pub host: String,
    pub pid: u32,
    pub cwd: String,
    pub state: State,
    pub since: u64,
}

/// One message. It never changes once written. On disk and on the wire it is an A2A Message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "A2a", into = "A2a")]
pub struct Message {
    pub id: MessageId,
    pub from: Target,
    pub to: Target,
    pub body: Body,
    pub time: u64,
    pub mode: Mode,
}

/// The A2A 1.0 shape of a [`Message`], with one text part.
#[derive(Serialize, Deserialize)]
struct A2a {
    #[serde(rename = "messageId")]
    message_id: MessageId,
    role: Role,
    parts: Vec<Part>,
    metadata: Metadata,
}

#[derive(Serialize, Deserialize)]
enum Role {
    #[serde(rename = "ROLE_AGENT")]
    Agent,
}

#[derive(Serialize, Deserialize)]
struct Part {
    text: Body,
}

#[derive(Serialize, Deserialize)]
struct Metadata {
    from: Target,
    to: Target,
    time: u64,
    mode: Mode,
}

impl TryFrom<A2a> for Message {
    type Error = String;
    fn try_from(a: A2a) -> Result<Self, String> {
        let [part] = <[Part; 1]>::try_from(a.parts).map_err(|_| "a message has one text part".to_string())?;
        let Metadata { from, to, time, mode } = a.metadata;
        Ok(Message { id: a.message_id, from, to, body: part.text, time, mode })
    }
}

impl From<Message> for A2a {
    fn from(m: Message) -> A2a {
        A2a {
            message_id: m.id,
            role: Role::Agent,
            parts: vec![Part { text: m.body }],
            metadata: Metadata { from: m.from, to: m.to, time: m.time, mode: m.mode },
        }
    }
}

/// A session as an A2A AgentCard. Pure.
pub fn card(peer: &Peer) -> Value {
    let card = &schema()["card"];
    json!({
        "name": peer.name,
        "description": peer.cwd,
        "version": card["version"],
        "supportedInterfaces": [],
        "capabilities": { "extensions": [{ "uri": card["extension"], "params": peer }] },
        "defaultInputModes": card["modes"],
        "defaultOutputModes": card["modes"],
        "skills": [],
    })
}

/// The box a message goes in and the `to` it carries. Pure.
pub fn route(
    address: &Address,
    peers: &[Peer],
    known: &[Name],
    host: &str,
) -> Result<(Name, Target), Refusal> {
    let name = match address {
        Address::Id(id) => {
            return match peers.iter().find(|p| &p.id == id) {
                Some(p) => Ok((p.name.clone(), Target::parse(id.as_str())?)),
                None => refuse("NOT_FOUND", format!("no session has the id {}.", id.as_str())),
            };
        }
        Address::At(name, at) if at != host => {
            return refuse(
                "UNREACHABLE",
                format!("{}@{at} is on another machine, and only this one is reached today.", name.as_str()),
            );
        }
        Address::Task(key) => {
            return refuse("UNREACHABLE", format!("{key} is a task, and no task engine carries messages yet."));
        }
        Address::At(name, _) | Address::Name(name) => name,
    };
    let live: Vec<&Peer> = peers.iter().filter(|p| &p.name == name).collect();
    if live.len() > 1 {
        let ids: Vec<String> = live.iter().map(|p| format!("{} ({})", p.id.as_str(), p.cwd)).collect();
        return refuse(
            "AMBIGUOUS",
            format!("{} sessions are named {}; send to an id: {}.", live.len(), name.as_str(), ids.join(", ")),
        );
    }
    if live.is_empty() && !known.contains(name) {
        let names: Vec<&str> = peers.iter().map(|p| p.name.as_str()).collect();
        return refuse(
            "NOT_FOUND",
            format!("no session was ever named {}; live: {}.", name.as_str(), names.join(", ")),
        );
    }
    Ok((name.clone(), Target::parse(name.as_str())?))
}

/// Whether `me` is to receive a message found in the box of its name. One addressed to an id
/// that has since exited falls to whoever holds the name.
pub fn visible(to: &Target, me: &Peer, peers: &[Peer]) -> bool {
    let to = to.as_str();
    to == me.name.as_str()
        || to == me.id.as_str()
        || (is_id(to) && !peers.iter().any(|p| p.id.as_str() == to))
}

/// What kind of program an MCP client is, from `clientInfo.name`.
pub fn kind(client: &str) -> Name {
    let client = client.split('@').next().unwrap_or("").to_ascii_lowercase();
    let known = schema()["kinds"].as_array().into_iter().flatten().find_map(|pair| {
        client.contains(pair[0].as_str()?).then(|| pair[1].as_str()).flatten()
    });
    let slug = slug(&client, 12);
    let chosen = match known {
        Some(k) => k,
        None if slug.is_empty() => "agent",
        None => &slug,
    };
    Name(chosen.to_string())
}

/// Lowercase letters, digits and single hyphens, at most `max` long.
fn slug(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().map(|c| c.to_ascii_lowercase()) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(max);
    out.trim_end_matches('-').to_string()
}

/// A session's name: its folder, then its program.
pub fn name_of(cwd: &Path, kind: &Name) -> Name {
    let folder = cwd.file_name().and_then(|n| n.to_str()).map(|n| slug(n, 32)).unwrap_or_default();
    let folder = if folder.is_empty() { "root".to_string() } else { folder };
    Name(format!("{folder}-{}", kind.as_str()))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn random() -> String {
    let mut b = [0u8; 4];
    // Without an entropy source nothing here is safe to name; the clock still keeps ids apart.
    if getrandom::getrandom(&mut b).is_err() {
        b = (now() as u32).to_le_bytes();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hostname() -> String {
    #[cfg(unix)]
    let raw = nix::unistd::gethostname().ok().and_then(|h| h.into_string().ok());
    #[cfg(not(unix))]
    let raw = std::env::var("COMPUTERNAME").ok();
    let host = slug(raw.unwrap_or_default().split('.').next().unwrap_or(""), 63);
    if host.is_empty() { "localhost".to_string() } else { host }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else { return false };
    pid > 0
        && !matches!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH)
        )
}

/// A session that was killed stays listed here.
#[cfg(not(unix))]
fn alive(_pid: u32) -> bool {
    true
}

/// A folder only its owner reads. One that is a symlink is refused.
fn private(dir: &Path) -> io::Result<()> {
    match fs::create_dir(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(io::Error::other(format!("{} is not a folder", dir.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Write by create-then-rename, so a reader sees a whole record or none.
fn write<T: Serialize>(dir: &Path, file: &str, record: &T) -> io::Result<()> {
    let tmp = dir.join(format!(".{file}.{}", random()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&tmp)?.write_all(&serde_json::to_vec(record)?)?;
    fs::rename(&tmp, dir.join(file))
}

/// A record, if the file is a plain file of sane size that parses.
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > limit("file") {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// The `.json` files of a folder, in name order.
fn records(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            (!name.starts_with('.') && name.ends_with(".json")).then(|| (name, e.path()))
        })
        .collect();
    found.sort();
    found
}

/// The directory and the boxes, as files under one root.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn dir(&self, parts: &[&str]) -> io::Result<PathBuf> {
        if let Some(parent) = self.root.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut dir = self.root.clone();
        private(&dir)?;
        for part in parts {
            dir.push(part);
            private(&dir)?;
        }
        Ok(dir)
    }

    /// Enter the directory, or rewrite this session's entry.
    pub fn join(&self, peer: &Peer) -> Result<(), Refusal> {
        self.dir(&["box", peer.name.as_str()])?;
        write(&self.dir(&["who"])?, &format!("{}.json", peer.id.as_str()), peer)?;
        Ok(())
    }

    /// Every live session, by name then id. One that is gone is removed on the way.
    pub fn who(&self) -> Vec<Peer> {
        let mut peers = Vec::new();
        for (_, path) in records(&self.root.join("who")) {
            let Some(peer) = read::<Peer>(&path) else { continue };
            if alive(peer.pid) {
                peers.push(peer);
            } else {
                self.leave(&peer);
            }
        }
        peers.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        peers
    }

    /// Take a session out of the directory.
    pub fn leave(&self, peer: &Peer) {
        let _ = fs::remove_file(self.root.join("who").join(format!("{}.json", peer.id.as_str())));
    }

    /// Names that have had a box.
    pub fn known(&self) -> Vec<Name> {
        fs::read_dir(self.root.join("box"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Name::parse(e.file_name().to_str()?).ok())
            .collect()
    }

    pub fn put(&self, name: &Name, message: &Message) -> Result<(), Refusal> {
        let dir = self.dir(&["box", name.as_str()])?;
        let max = limit("unread");
        if records(&dir).len() as u64 >= max {
            return refuse("FULL", format!("{} has {max} unread messages already.", name.as_str()));
        }
        write(&dir, &format!("{}.json", message.id.as_str()), message)?;
        self.prune(&dir.join("seen"));
        Ok(())
    }

    /// Unread messages for `me`, oldest first, marked read as they are taken; with `all`, the
    /// newest read ones before them.
    pub fn take(&self, me: &Peer, all: bool) -> Result<Vec<Message>, Refusal> {
        let peers = self.who();
        let page = limit("page") as usize;
        let dir = self.dir(&["box", me.name.as_str()])?;
        let seen = self.dir(&["box", me.name.as_str(), "seen"])?;
        let mut out = Vec::new();
        if all {
            out = records(&seen)
                .iter()
                .filter_map(|(_, path)| read::<Message>(path))
                .filter(|m| visible(&m.to, me, &peers))
                .collect();
            out.drain(..out.len().saturating_sub(page));
        }
        let mut taken = 0;
        for (file, path) in records(&dir) {
            if taken == page {
                break;
            }
            let Some(message) = read::<Message>(&path) else { continue };
            // The rename decides which of two readers got it.
            if visible(&message.to, me, &peers) && fs::rename(&path, seen.join(&file)).is_ok() {
                out.push(message);
                taken += 1;
            }
        }
        self.prune(&seen);
        Ok(out)
    }

    pub fn unread(&self, me: &Peer) -> usize {
        let found: Vec<Message> = records(&self.root.join("box").join(me.name.as_str()))
            .iter()
            .filter_map(|(_, path)| read(path))
            .collect();
        if found.is_empty() {
            return 0;
        }
        let peers = self.who();
        found.iter().filter(|m| visible(&m.to, me, &peers)).count()
    }

    /// Drop read messages past their age or beyond the count kept.
    fn prune(&self, seen: &Path) {
        let all = records(seen);
        let excess = all.len().saturating_sub(limit("seen") as usize);
        let oldest = now().saturating_sub(limit("age"));
        for (i, (file, path)) in all.iter().enumerate() {
            let time: u64 = file.split('-').next().and_then(|t| t.parse().ok()).unwrap_or(0);
            if i < excess || time < oldest {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// This process's session: its entry in the directory and what it does with it.
pub struct Seat {
    store: Store,
    me: Mutex<Option<(Peer, usize)>>,
}

/// Held while a tool call runs; the session is busy as long as one is held.
pub struct Busy<'a>(&'a Seat);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.running(-1);
    }
}

/// The seat of this process, under `~/.hanzo/msg`.
pub fn seat() -> &'static Seat {
    static SEAT: OnceLock<Seat> = OnceLock::new();
    SEAT.get_or_init(|| {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Seat::new(Store::at(home.join(".hanzo").join("msg")))
    })
}

impl Seat {
    pub fn new(store: Store) -> Self {
        Self { store, me: Mutex::new(None) }
    }

    /// Register this session, once. `client` is the MCP client's name.
    pub fn join(&self, client: &str) -> Result<Peer, Refusal> {
        let mut me = self.me.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((peer, _)) = me.as_ref() {
            return Ok(peer.clone());
        }
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let kind = kind(client);
        let peer = Peer {
            name: name_of(&cwd, &kind),
            id: Id(random()),
            kind,
            host: hostname(),
            pid: std::process::id(),
            cwd: cwd.display().to_string(),
            state: State::Idle,
            since: now(),
        };
        self.store.join(&peer)?;
        *me = Some((peer.clone(), 0));
        Ok(peer)
    }

    pub fn leave(&self) {
        if let Some((peer, _)) = self.me.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.store.leave(&peer);
        }
    }

    fn running(&self, change: isize) {
        let mut me = self.me.lock().unwrap_or_else(|e| e.into_inner());
        let Some((peer, calls)) = me.as_mut() else { return };
        *calls = calls.saturating_add_signed(change);
        let state = if *calls == 0 { State::Idle } else { State::Busy };
        if peer.state != state {
            peer.state = state;
            // Presence is a hint; a failed write must not fail the call it describes.
            let _ = self.store.join(peer);
        }
    }

    pub fn busy(&self) -> Busy<'_> {
        self.running(1);
        Busy(self)
    }

    pub fn unread(&self) -> usize {
        let me = self.me.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(p, _)| p.clone());
        me.map_or(0, |me| self.store.unread(&me))
    }

    fn act(&self, client: &str, args: &Value) -> Result<Value, Refusal> {
        let text = |key: &str| args.get(key).and_then(Value::as_str);
        let me = self.join(client)?;
        match text("action").unwrap_or("") {
            "who" => {
                let peers = self.store.who();
                let page = limit("page") as usize;
                let from: usize = text("cursor").and_then(|c| c.parse().ok()).unwrap_or(0);
                let shown: Vec<Value> = peers.iter().skip(from).take(page).map(card).collect();
                let mut out = json!({ "self": me.id, "who": shown });
                if from + page < peers.len() {
                    out["cursor"] = json!((from + page).to_string());
                }
                Ok(out)
            }
            "send" => {
                let address = Address::parse(text("to").unwrap_or(""))?;
                let body = Body::parse(text("body").unwrap_or(""))?;
                let peers = self.store.who();
                let (name, to) = route(&address, &peers, &self.store.known(), &me.host)?;
                let shared = peers.iter().any(|p| p.name == me.name && p.id != me.id);
                let from = if shared { me.id.as_str() } else { me.name.as_str() };
                let time = now();
                let message = Message {
                    id: MessageId(format!("{time:013}-{}", random())),
                    from: Target::parse(from)?,
                    to,
                    body,
                    time,
                    mode: Mode::Unknown,
                };
                self.store.put(&name, &message)?;
                Ok(json!({ "messageId": message.id, "to": message.to, "from": message.from }))
            }
            "recv" => {
                let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
                let notice = &schema()["notice"];
                let messages: Vec<Value> = self
                    .store
                    .take(&me, all)?
                    .into_iter()
                    .map(|m| {
                        let mut v = json!(m);
                        v["metadata"]["notice"] = notice.clone();
                        v
                    })
                    .collect();
                Ok(json!({ "messages": messages }))
            }
            other => refuse(
                "INVALID_ARGS",
                crate::tools::no_verb("msg", other, &["who", "send", "recv"], &[]),
            ),
        }
    }

    /// One `msg` call, answered in the shared `{ok,data,error,meta}` envelope.
    pub fn call(&self, client: &str, args: &Value) -> Value {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        match self.act(client, args) {
            Ok(data) => crate::tools::envelope_ok("msg", action, data),
            Err(r) => crate::tools::envelope_err("msg", action, r.code, r.message),
        }
    }
}

/// Say in a finished MCP result how many messages wait: in its `meta` object when its text is
/// an envelope, else in a text block of its own.
pub fn stamp(result: &mut Value, unread: usize) {
    if unread == 0 {
        return;
    }
    let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) else { return };
    if let Some(text) = content.first_mut().and_then(|c| c.get_mut("text")) {
        if let Some(Ok(mut body)) = text.as_str().map(serde_json::from_str::<Value>) {
            // Only an envelope is rewritten: other JSON with a `meta` is someone's data.
            let envelope = body.get("ok").is_some_and(Value::is_boolean);
            if let Some(meta) = body.get_mut("meta").and_then(Value::as_object_mut).filter(|_| envelope) {
                meta.insert("unread".into(), json!(unread));
                *text = Value::String(body.to_string());
                return;
            }
        }
    }
    content.push(json!({ "type": "text", "text": json!({ "meta": { "unread": unread } }).to_string() }));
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
        self.execute_with(params, &Ctx::default()).await
    }

    async fn execute_with(&self, params: Value, ctx: &Ctx) -> Result<ToolResult> {
        Ok(ToolResult::ok(seat().call(ctx.client_info().unwrap_or(""), &params)))
    }
}
