//! The seat: one pilot for each login. The process holding the lock owns the
//! desktop and answers on the login's `zapd` router as `desktop/computer`;
//! everyone else calls it. When it exits the kernel frees the lock and the next
//! caller takes it.
//!
//! Callers on other computers arrive through this computer's daemon: the seat
//! dials it and waits, and the daemon answers when a caller comes, saying
//! whether a person or an agent dialled. The same frames follow.

mod screen;

pub use screen::Desk;

use crate::ask::{self, Ask};
use crate::pilot::{Parts, Pending, Pilot, Request};
use crate::{Caller, Event, Mode, Reported};
use anyhow::{anyhow, bail, Context as _, Result};
use hanzo_voice::sound::{Out, Source, Tap};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use zapd::frame::{self, Descriptor, Frame};

/// The id the seat registers; the router adds the host.
pub const PROVIDER: &str = "desktop/computer";
/// How long the app waits for another holder to leave.
const LEAVE: Duration = Duration::from_secs(2);
/// Records `history` returns when not told, and at most.
const RECORDS: u64 = 50;
const MOST: u64 = 500;
/// Callers that may listen for events at once.
const LISTENERS: usize = 16;
/// Where this computer's daemon says what it runs.
const DAEMON: &str = "127.0.0.1:3690";

pub use hanzo_fleet::encode;
use hanzo_fleet::ALIVE;

/// The action and its arguments, from a payload of exactly that shape.
fn decode(mut b: &[u8]) -> Option<(String, Value, Vec<u8>)> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (head, rest) = b.split_at_checked(n)?;
        *b = rest;
        Some(head)
    }
    fn short(b: &mut &[u8]) -> Option<String> {
        let n = u16::from_le_bytes(take(b, 2)?.try_into().ok()?);
        String::from_utf8(take(b, n.into())?.to_vec()).ok()
    }
    fn long<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
        let n = u32::from_le_bytes(take(b, 4)?.try_into().ok()?);
        take(b, usize::try_from(n).ok()?)
    }
    let action = short(&mut b)?;
    let count = u16::from_le_bytes(take(&mut b, 2)?.try_into().ok()?);
    if count > 2 {
        return None;
    }
    let args = match count {
        0 => json!({}),
        _ if short(&mut b)? == "args" => serde_json::from_slice(long(&mut b)?).ok()?,
        _ => return None,
    };
    let sound = match count {
        2 if short(&mut b)? == "sound" => long(&mut b)?.to_vec(),
        2 => return None,
        _ => Vec::new(),
    };
    (b.is_empty() && args.is_object()).then_some((action, args, sound))
}

/// What a request from outside this process gets. An agent may look, ask,
/// refuse and lower, and never allow or raise; a person who dialled from another
/// computer may do what the person here does. The router does not say who sent
/// a request, so from there it is an agent.
fn serve(pilot: &Pilot, caller: Caller, action: &str, args: &Value) -> Result<Value, String> {
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    let step = || {
        args.get("step")
            .and_then(Value::as_u64)
            .ok_or_else(|| "`step` is the number of a held step".to_string())
    };
    // A number, or one written out, as a command line gives it.
    let goal = || match args.get("goal") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .map(Some)
            .ok_or_else(|| "`goal` is the number of a goal".to_string()),
    };
    match action {
        "terminals" if args["machine"] == "all" => Ok(json!(pilot.computers())),
        "terminals" | "read" | "send" | "start" | "stop" | "answer"
            if text("machine").is_some_and(elsewhere) =>
        {
            let mut sent = args.clone();
            if let Some(fields) = sent.as_object_mut() {
                fields.remove("machine");
            }
            pilot
                .ask_computer(&caller, text("machine").unwrap_or_default(), action, &sent)
                .map_err(|e| format!("{e:#}"))
        }
        "terminals" => Ok(json!(pilot.snapshot().lines)),
        "read" | "send" | "start" => manage(pilot, caller, action, args),
        // By id, one line; without, Autopilot's own goals and held steps.
        "stop" | "answer" if args.get("id").is_some() => manage(pilot, caller, action, args),
        "status" => {
            let now = pilot.snapshot();
            Ok(json!({
                "mode": now.mode,
                "terminals": now.terminals,
                "pending": now.pending.iter().map(held).collect::<Vec<_>>(),
                "grants": now.grants,
                "paused": now.paused,
                "timing": now.timing,
            }))
        }
        "history" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(RECORDS);
            let records = pilot
                .history(limit.min(MOST) as usize)
                .map_err(|e| e.to_string())?;
            Ok(json!(records))
        }
        "ask" => {
            let text = text("text").ok_or("`text` is the request in words")?;
            Ok(json!({"goal": pilot.ask_by(caller, text)}))
        }
        "goals" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(RECORDS);
            let limit = limit.min(MOST) as usize;
            let Some(id) = goal()? else {
                let goals = pilot.goals(limit).map_err(|e| e.to_string())?;
                return Ok(goals.iter().map(|g| g.view()).collect());
            };
            let (goal, log) = pilot
                .goal(id, limit)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("there is no goal {id}"))?;
            let mut view = goal.view();
            view["log"] = json!(log);
            Ok(view)
        }
        "stop" => {
            match goal()? {
                Some(id) => pilot.halt(id),
                None => pilot.stop(),
            }
            Ok(json!({}))
        }
        "mode" => {
            let mode: Mode = serde_json::from_value(args.get("value").cloned().unwrap_or_default())
                .map_err(|_| "`value` is manual, cowork or autopilot".to_string())?;
            if mode > pilot.mode() && caller != Caller::Person {
                return Err("only the person raises the mode, in the desktop app".into());
            }
            pilot.set_mode(mode);
            Ok(json!({}))
        }
        "answer" => {
            if let Some(id) = goal()? {
                let text = text("text").ok_or("`text` is your answer in words")?;
                pilot.reply_by(caller, id, text);
                return Ok(json!({}));
            }
            let allow = args.get("allow") != Some(&Value::Bool(false));
            if allow && caller != Caller::Person {
                return Err("only the person allows a step".into());
            }
            let always = args.get("always") == Some(&Value::Bool(true));
            pilot.answer(step()?, allow, allow && always);
            Ok(json!({}))
        }
        "forget" => {
            let grant = serde_json::from_value(args.get("grant").cloned().unwrap_or_default())
                .map_err(|_| "`grant` is one of those `status` lists".to_string())?;
            pilot.forget(grant);
            Ok(json!({}))
        }
        _ => Err(format!("the seat does not do `{action}`")),
    }
}

/// Whether `machine` names another computer.
fn elsewhere(machine: &str) -> bool {
    !machine.eq_ignore_ascii_case(&crate::pilot::here())
}

fn manage(pilot: &Pilot, caller: Caller, action: &str, args: &Value) -> Result<Value, String> {
    let request = Request::read(action, args).map_err(|e| format!("{e:#}"))?;
    pilot.manage(caller, request).map_err(|e| format!("{e:#}"))
}

/// A step waiting for an answer, as `status` and `watch` list it.
fn held(pending: &Pending) -> Value {
    let step = &pending.step;
    json!({
        "id": step.id,
        "text": ask::sentence(step),
        "app": step.terminal.is_none().then_some(&pending.app),
        "terminal": step.terminal,
        "reason": pending.reason,
        "grant": pending.grant,
    })
}

fn envelope(result: Result<Value, String>) -> Vec<u8> {
    match result {
        Ok(data) => json!({"ok": true, "data": data, "error": null}),
        Err(error) => json!({"ok": false, "data": null, "error": error}),
    }
    .to_string()
    .into_bytes()
}

#[cfg(unix)]
async fn dial() -> io::Result<tokio::net::UnixStream> {
    let stream = tokio::net::UnixStream::connect(zapd::socket_path()).await?;
    let peer = stream
        .peer_cred()?
        .pid()
        .and_then(|p| u32::try_from(p).ok());
    trusted(peer)?;
    Ok(stream)
}

#[cfg(windows)]
async fn dial() -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let pipe = tokio::net::windows::named_pipe::ClientOptions::new().open(zapd::socket_path())?;
    let mut pid = 0;
    // SAFETY: the handle is the open pipe's, and `pid` outlives the call.
    let found = unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as _, &mut pid) };
    trusted((found != 0).then_some(pid))?;
    Ok(pipe)
}

/// The door counts only when the process holding the router lock serves it.
fn trusted(peer: Option<u32>) -> io::Result<()> {
    if peer.is_none() || peer != zapd::holder() {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "the router's door is not served by its lock holder",
        ));
    }
    Ok(())
}

/// What the serving side and the handle share.
struct Inner {
    pilot: Arc<Pilot>,
    /// Held while this process has the seat.
    lock: Mutex<Option<File>>,
    /// This holder is the desktop app, which does not leave.
    window: bool,
    eyes: screen::Eyes,
    hands: screen::Hands,
    end: watch::Sender<bool>,
}

impl Inner {
    /// Lets the seat go, between two acts.
    fn leave(&self) {
        self.pilot.leave();
        self.lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// The seat, held. Calls on it are the person's own.
pub struct Seat {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

impl std::ops::Deref for Seat {
    type Target = Pilot;

    fn deref(&self) -> &Pilot {
        &self.inner.pilot
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.inner.end.send_replace(true);
        if let Some(thread) = self.thread.take() {
            // A panic there ended the serving, which is what ending does.
            let _ = thread.join();
        }
        self.inner.leave();
    }
}

/// Where the lock is: beside the router's, in a directory only this user can use.
fn directory() -> Result<std::path::PathBuf> {
    let dir = zapd::runtime_dir();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let found = std::fs::symlink_metadata(&dir)?;
        // SAFETY: getuid cannot fail.
        let me = unsafe { libc::getuid() };
        if !found.is_dir() || found.uid() != me || found.mode() & 0o077 != 0 {
            bail!("{} is not a directory of this user's alone", dir.display());
        }
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn open(path: &Path) -> Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
        .open(path)
        .with_context(|| format!("open {}", path.display()))
}

/// The lock, if nobody has it.
fn take(path: &Path) -> Result<Option<File>> {
    let file = open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e).context("lock the seat"),
    }
}

/// The seat's id on the router, if someone holds it.
pub async fn find(node: &zapd::Node) -> io::Result<Option<String>> {
    let nodes = node.nodes(LEAVE).await?;
    Ok(nodes.into_iter().map(|n| n.id).find(|id| {
        let mut parts = id.split('/');
        parts.next() == Some("desktop") && parts.next_back() == Some("computer")
    }))
}

/// Calls the holder of the seat and gives its envelope; `None` when nobody is
/// on the router to take the call.
pub async fn call(
    node: &zapd::Node,
    action: &str,
    args: &Value,
    wait: Duration,
) -> Result<Option<Value>> {
    let Some(to) = find(node).await? else {
        return Ok(None);
    };
    let payload = encode(action, &[("args".into(), args.to_string())]);
    let answer = node.call(&to, payload, wait).await?;
    Ok(Some(serde_json::from_slice(&answer)?))
}

/// This process's node for speaking to another holder.
fn node() -> &'static zapd::Node {
    static NODE: std::sync::OnceLock<zapd::Node> = std::sync::OnceLock::new();
    NODE.get_or_init(|| {
        zapd::Node::join(
            &format!("desktop/p{}", std::process::id()),
            frame::ROLE_CONSUMER,
            "hanzo",
            &[],
        )
    })
}

/// Takes the lock. The desktop app first asks whoever has it to leave.
fn claim(path: &Path, app: bool) -> Result<File> {
    if let Some(lock) = take(path)? {
        return Ok(lock);
    }
    if !app {
        bail!("another program has the seat");
    }
    let end = Instant::now() + LEAVE;
    let mut said = None;
    loop {
        // On a thread of its own, so a caller with a runtime may take the seat.
        let asked = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    zapd::block_on(async {
                        tokio::time::timeout(
                            Duration::from_millis(500),
                            call(node(), "leave", &json!({}), Duration::from_millis(500)),
                        )
                        .await
                    })
                })
                .join()
        });
        if let Ok(Ok(Ok(Some(answer)))) = asked {
            said = answer["error"].as_str().map(str::to_string);
        }
        if let Some(lock) = take(path)? {
            return Ok(lock);
        }
        if Instant::now() >= end {
            return Err(anyhow!(said.unwrap_or_else(|| {
                "another program has the seat and did not leave".into()
            })));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Takes the seat: starts the pilot and serves it to this login.
pub fn hold(
    parts: impl FnOnce() -> Result<Parts> + Send + 'static,
    ask: Box<dyn Ask>,
) -> Result<Seat> {
    let seat = hold_on(parts, ask, Arc::new(hanzo_computer::native))?;
    let pilot = Arc::downgrade(&seat.inner.pilot);
    std::thread::Builder::new()
        .name("daemon".into())
        .spawn(move || hear(DAEMON, &pilot))?;
    Ok(seat)
}

/// The agents an event of the daemon's lists, when it lists them.
fn agents(line: &str) -> Option<Vec<Reported>> {
    let event: Value = serde_json::from_str(line.strip_prefix("data:")?.trim()).ok()?;
    serde_json::from_value(event.get("agents")?.clone()).ok()
}

/// Passes on what the daemon says it runs, for as long as the seat is held. A
/// daemon that is not there is dialled again, ever more seldom.
fn hear(at: &str, pilot: &std::sync::Weak<Pilot>) {
    let mut wait = Duration::from_secs(1);
    while pilot.strong_count() > 0 {
        if let Ok(mut stream) = std::net::TcpStream::connect(at) {
            // HTTP/1.0, so the events come unchunked.
            let ask =
                "GET /v1/events HTTP/1.0\r\nHost: localhost\r\nAccept: text/event-stream\r\n\r\n";
            if stream.write_all(ask.as_bytes()).is_ok() {
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    let Some(pilot) = pilot.upgrade() else { return };
                    if let Some(agents) = agents(&line) {
                        wait = Duration::from_secs(1);
                        pilot.told(agents);
                    }
                }
                // What it listed is not known to run any more.
                if let Some(pilot) = pilot.upgrade() {
                    pilot.told(Vec::new());
                }
            }
        }
        std::thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(30));
    }
}

/// `hold`, seeing and driving the desktop `desk` connects to.
pub fn hold_on(
    parts: impl FnOnce() -> Result<Parts> + Send + 'static,
    ask: Box<dyn Ask>,
    desk: Desk,
) -> Result<Seat> {
    zapd::embed();
    let window = ask.window();
    let lock = claim(&directory()?.join("computer.lock"), window)?;
    let pilot = Arc::new(Pilot::seated(parts, Arc::from(ask))?);
    let (end, ended) = watch::channel(false);
    let inner = Arc::new(Inner {
        eyes: {
            let pilot = pilot.clone();
            let state = move || screen::state(&pilot.snapshot());
            screen::Eyes::start(state, desk.clone())?
        },
        hands: screen::Hands::start(pilot.clone(), desk)?,
        pilot,
        lock: Mutex::new(Some(lock)),
        window,
        end,
    });
    let theirs = inner.clone();
    let thread = std::thread::Builder::new()
        .name("seat".into())
        .spawn(move || {
            zapd::block_on(async {
                tokio::join!(provide(theirs.clone(), ended.clone()), offer(theirs, ended));
            })
        })?;
    // The first word-reading must not be a request's wait. It ends by itself.
    std::thread::spawn(hanzo_computer::warm);
    Ok(Seat {
        inner,
        thread: Some(thread),
    })
}

/// Stays on the router until the seat is let go.
async fn provide(inner: Arc<Inner>, mut ended: watch::Receiver<bool>) {
    let mut wait = Duration::from_millis(5);
    loop {
        if *ended.borrow() {
            return;
        }
        if let Ok(stream) = dial().await {
            let began = Instant::now();
            // A dropped connection is joined again below; nothing is lost with it.
            let _ = session(stream, &inner, &mut ended, false).await;
            if began.elapsed() > Duration::from_secs(1) {
                wait = Duration::from_millis(5);
            }
        }
        tokio::select! {
            _ = ended.changed() => return,
            _ = tokio::time::sleep(wait) => {}
        }
        wait = (wait * 2).min(Duration::from_secs(1));
    }
}

/// Waits at the daemon's door for callers from other computers and serves each.
#[cfg(unix)]
async fn offer(inner: Arc<Inner>, mut ended: watch::Receiver<bool>) {
    let first = Duration::from_millis(50);
    let mut wait = first;
    loop {
        if *ended.borrow() {
            return;
        }
        let met = tokio::select! {
            _ = ended.changed() => return,
            met = meet() => met,
        };
        match met {
            Ok((stream, person)) => {
                wait = first;
                let inner = inner.clone();
                let mut ended = ended.clone();
                tokio::spawn(async move {
                    // The caller's connection ending is the end of it.
                    let _ = session(stream, &inner, &mut ended, person).await;
                });
            }
            Err(_) => {
                // No daemon here, or it went away.
                tokio::select! {
                    _ = ended.changed() => return,
                    _ = tokio::time::sleep(wait) => {}
                }
                wait = (wait * 2).min(Duration::from_secs(30));
            }
        }
    }
}

/// The daemon takes callers on unix only.
#[cfg(not(unix))]
async fn offer(_: Arc<Inner>, _: watch::Receiver<bool>) {}

/// The daemon's socket: this login's daemon, else the system service's.
#[cfg(unix)]
async fn door() -> io::Result<tokio::net::UnixStream> {
    if let Some(own) = dirs::data_local_dir() {
        if let Ok(stream) = tokio::net::UnixStream::connect(own.join("hanzo/door.sock")).await {
            return Ok(stream);
        }
    }
    tokio::net::UnixStream::connect("/run/hanzo/door.sock").await
}

/// One wait at the door: the caller's stream, and whether a person dialled.
#[cfg(unix)]
async fn meet() -> io::Result<(tokio::net::UnixStream, bool)> {
    let mut stream = door().await?;
    let ask = "GET /v1/computer/seat HTTP/1.1\r\nUpgrade: zapd\r\nConnection: Upgrade\r\n\r\n";
    stream.write_all(ask.as_bytes()).await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        head.push(stream.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    if !head.starts_with("HTTP/1.1 101") {
        return Err(io::ErrorKind::ConnectionRefused.into());
    }
    Ok((stream, head.contains("\r\nCaller: person\r\n")))
}

/// Sound packets that may wait to be written: 200 ms. Older ones are dropped.
const SOUNDS: usize = 10;

/// This computer's sound going out to whoever asked, and a caller's voice
/// coming in to its speaker.
#[derive(Default)]
struct Sound {
    taps: HashMap<String, Vec<Tap>>,
    out: Option<Out>,
}

impl Sound {
    /// Sends `to` the sources `from` names until it names none or goes away.
    fn send(
        &mut self,
        to: &str,
        args: &Value,
        packets: &mpsc::Sender<Frame>,
    ) -> Result<(), String> {
        let from = args
            .get("from")
            .and_then(Value::as_array)
            .ok_or("`from` lists speaker, microphone or neither")?;
        let from = from
            .iter()
            .map(|name| match name.as_str() {
                Some("speaker") => Ok(Source::Speaker),
                Some("microphone") => Ok(Source::Microphone),
                _ => Err("`from` lists speaker, microphone or neither"),
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.taps.remove(to);
        if from.is_empty() {
            return Ok(());
        }
        if self.taps.len() >= LISTENERS {
            return Err("too many are listening already".into());
        }
        let taps = from
            .into_iter()
            .map(|source| {
                let (packets, to) = (packets.clone(), to.to_string());
                Tap::open(source, move |packet| {
                    // A full queue means a slow line: the packet is dropped.
                    let _ = packets.try_send(Frame::new(frame::EVENT, "", to.as_str(), packet));
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        self.taps.insert(to.to_string(), taps);
        Ok(())
    }

    fn play(&mut self, packet: &[u8]) -> Result<(), String> {
        let out = match &mut self.out {
            Some(out) => out,
            none => none.insert(Out::open().map_err(|e| e.to_string())?),
        };
        out.play(packet);
        Ok(())
    }
}

/// Who asked for events on this connection.
#[derive(Default)]
struct Listeners(HashMap<String, Arc<AtomicBool>>);

impl Listeners {
    fn add(
        &mut self,
        to: &str,
        pilot: &Pilot,
        out: mpsc::UnboundedSender<Frame>,
    ) -> Result<(), String> {
        self.drop(to);
        if self.0.len() >= LISTENERS {
            return Err("too many are listening already".into());
        }
        let gone = Arc::new(AtomicBool::new(false));
        self.0.insert(to.to_string(), gone.clone());
        let events = pilot.subscribe();
        let to = to.to_string();
        std::thread::Builder::new()
            .name("events".into())
            .spawn(move || {
                // Ends with the pilot, or at the first event after the listener left.
                loop {
                    let event = match events.recv_timeout(ALIVE) {
                        Ok(event) => event,
                        Err(RecvTimeoutError::Timeout) => Event::Alive,
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    let Ok(body) = serde_json::to_vec(&event) else {
                        continue;
                    };
                    let frame = Frame::new(frame::EVENT, "", to.as_str(), body);
                    if gone.load(Ordering::SeqCst) || out.send(frame).is_err() {
                        break;
                    }
                }
            })
            .map(drop)
            .map_err(|e| e.to_string())
    }

    fn drop(&mut self, gone: &str) {
        if let Some(flag) = self.0.remove(gone) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn clear(&mut self) {
        for (_, flag) in self.0.drain() {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

/// Answers `to` when the payload is ready.
fn reply(out: &mpsc::UnboundedSender<Frame>, to: String) -> screen::Reply {
    let out = out.clone();
    Box::new(move |payload| {
        // The connection may have gone; then nobody is waiting.
        let _ = out.send(Frame::new(frame::RESPONSE, "", to, payload));
    })
}

/// Pushes to `to`, for as long as the connection writes.
fn push(out: &mpsc::UnboundedSender<Frame>, to: String) -> screen::Push {
    let out = out.clone();
    Box::new(move |payload| {
        out.send(Frame::new(frame::EVENT, "", to.as_str(), payload))
            .is_ok()
    })
}

/// One connection: to the router, or from a caller through the daemon.
/// `person` says the other end is the person, who dialled from another computer.
async fn session<S>(
    stream: S,
    inner: &Arc<Inner>,
    ended: &mut watch::Receiver<bool>,
    person: bool,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let hello = Frame::new(
        frame::HELLO,
        PROVIDER,
        "",
        frame::encode_hello(&Descriptor {
            role: frame::ROLE_PROVIDER,
            brand: "hanzo".into(),
            caps: Vec::new(),
            attrs: Vec::new(),
        }),
    );
    writer.write_all(&hello.encode()).await?;
    let (out, mut queued) = mpsc::unbounded_channel::<Frame>();
    // Answers go first; sound waits behind them, and only so much of it.
    let (packets, mut heard) = mpsc::channel::<Frame>(SOUNDS);
    let write = tokio::spawn(async move {
        loop {
            let frame = tokio::select! {
                biased;
                frame = queued.recv() => match frame {
                    Some(frame) => frame,
                    None => break,
                },
                Some(frame) = heard.recv() => frame,
            };
            if writer.write_all(&frame.encode()).await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    });
    // A frame read is never dropped half way, so reading has a task of its own.
    let (inbound, mut frames) = mpsc::channel(16);
    let read = tokio::spawn(async move {
        while let Ok(Some(frame)) = Frame::read(&mut reader).await {
            if inbound.send(frame).await.is_err() {
                break;
            }
        }
    });
    let mut listeners = Listeners::default();
    let mut sound = Sound::default();
    // Tells this connection's watchers from another's of the same name.
    static LINES: AtomicU64 = AtomicU64::new(0);
    let line = LINES.fetch_add(1, Ordering::Relaxed);
    let left = loop {
        let frame = tokio::select! {
            _ = ended.changed() => break false,
            frame = frames.recv() => match frame {
                Some(frame) => frame,
                None => break false,
            },
        };
        match frame.typ {
            frame::PEER_DISCONNECTED => {
                // The id, after its u16 length.
                let id = frame.payload.get(2..).unwrap_or_default();
                listeners.drop(&String::from_utf8_lossy(id));
                sound.taps.remove(&*String::from_utf8_lossy(id));
                inner
                    .eyes
                    .gone((line, String::from_utf8_lossy(id).into_owned()));
            }
            frame::ERROR => {
                let why = String::from_utf8_lossy(&frame.payload);
                if let Some(gone) = why.strip_prefix("no_route:") {
                    listeners.drop(gone);
                    sound.taps.remove(gone);
                    inner.eyes.gone((line, gone.to_string()));
                }
            }
            frame::ROUTE => {
                let from = frame.from;
                let answer =
                    |result| Frame::new(frame::RESPONSE, "", from.clone(), envelope(result));
                // A web page is never a caller.
                let response = match decode(&frame.payload) {
                    _ if from.starts_with("browser/") => {
                        answer(Err("a browser may not call the seat".into()))
                    }
                    None => answer(Err("that is not a request".into())),
                    Some((action, ..)) if action == "leave" => {
                        if inner.window {
                            answer(Err("the desktop app has the seat".into()))
                        } else {
                            let holder = inner.clone();
                            // Waits for the act in hand.
                            let _ = tokio::task::spawn_blocking(move || holder.leave()).await;
                            let _ = out.send(answer(Ok(json!({}))));
                            break true;
                        }
                    }
                    Some((action, ..)) if !person && (action == "sound" || action == "play") => {
                        answer(Err("only a person may hear or speak here".into()))
                    }
                    Some((action, args, _)) if action == "sound" => {
                        answer(sound.send(&from, &args, &packets).map(|()| json!({})))
                    }
                    Some((action, _, packet)) if action == "play" => match sound.play(&packet) {
                        // Played sound is not answered.
                        Ok(()) => continue,
                        Err(e) => answer(Err(e)),
                    },
                    Some((action, args, _)) if action == "watch" => {
                        let number = |key: &str| args.get(key).and_then(Value::as_u64);
                        let edge = number("edge").and_then(|e| u32::try_from(e).ok());
                        inner.eyes.watch(
                            (line, from.clone()),
                            number("have").unwrap_or(0),
                            edge.unwrap_or(u32::MAX).max(64),
                            reply(&out, from.clone()),
                            push(&out, from),
                        );
                        continue;
                    }
                    Some((action, ..)) if action == "seen" => {
                        // What was pushed is taken; this is not answered.
                        inner.eyes.seen((line, from));
                        continue;
                    }
                    Some((action, args, _)) if screen::Hands::does(&action) => {
                        inner.hands.send(action, args, reply(&out, from));
                        continue;
                    }
                    Some((action, ..)) if action == "events" => {
                        match listeners.add(&from, &inner.pilot, out.clone()) {
                            Ok(()) => answer(Ok(json!({}))),
                            Err(e) => answer(Err(e)),
                        }
                    }
                    Some((action, args, _)) => {
                        // On its own task, so a stop is never behind a slower call.
                        let pilot = inner.pilot.clone();
                        let caller = match person {
                            true => Caller::Person,
                            false => Caller::Agent { name: from.clone() },
                        };
                        let out = out.clone();
                        tokio::spawn(async move {
                            let result = tokio::task::spawn_blocking(move || {
                                serve(&pilot, caller, &action, &args)
                            })
                            .await
                            .unwrap_or_else(|_| Err("the request failed".into()));
                            let response = Frame::new(frame::RESPONSE, "", from, envelope(result));
                            // The connection may have gone; then nobody is waiting.
                            let _ = out.send(response);
                        });
                        continue;
                    }
                };
                let _ = out.send(response);
            }
            _ => {}
        }
    };
    listeners.clear();
    inner.eyes.left(line);
    drop(out);
    if left {
        // The answer is on its way before the connection closes.
        let _ = tokio::time::timeout(Duration::from_secs(1), write).await;
        inner.end.send_replace(true);
    } else {
        write.abort();
    }
    read.abort();
    Ok(())
}
