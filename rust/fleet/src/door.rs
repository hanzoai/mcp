//! The seat of another computer of the organisation, reached over the
//! zero-trust network. One circuit per computer: opened on first use, kept, and
//! opened again after it drops.
//!
//! A computer is named by the person and addressed by its device id from
//! `/v1/devices`. `hanzo-zt` listens on a loopback port and carries each
//! connection to the computer's service; the daemon there checks the id is its
//! own, joins the stream to the seat, and the seat's own frames follow. One
//! login's computers share a network identity, so a connection may land on
//! another of them: that one refuses, and the next is tried.

use crate::device::{pick, rows};
use crate::{encode, Caller, Device, Id, View};
use anyhow::{anyhow, bail, Context as _, Result};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use zapd::frame::{self, Frame};

const CONTROLLER: &str = "https://api.hanzo.ai/v1/zt";
/// How long a circuit may take to open.
const OPEN: Duration = Duration::from_secs(20);
/// The answer of a computer that is not the one asked for.
const ELSEWHERE: &str = "HTTP/1.1 421 ";
/// How long one answer may take.
const ANSWER: Duration = Duration::from_secs(15);

/// One computer's circuit.
#[derive(Default)]
pub(crate) struct Link {
    /// Who the far side is told dials.
    pub(crate) caller: Caller,
    /// The computer's id.
    id: Id,
    /// Where the tunnel to it listens.
    at: Option<SocketAddr>,
    tunnel: Option<Child>,
    pub(crate) stream: Option<TcpStream>,
}

type Links = Mutex<HashMap<(String, Caller), Arc<tokio::sync::Mutex<Link>>>>;

/// Does `action` on the computer named `machine` and gives back its data.
pub async fn ask(caller: Caller, machine: &str, action: &str, args: &Value) -> Result<Value> {
    static LINKS: OnceLock<Links> = OnceLock::new();
    let link = LINKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry((machine.to_string(), caller))
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(Link::new(caller))))
        .clone();
    let mut link = link.lock().await;
    link.ensure(machine).await?;
    link.ask(action, args).await
}

impl Link {
    /// A circuit not yet opened, dialling as `caller`.
    pub(crate) fn new(caller: Caller) -> Self {
        Link {
            caller,
            ..Link::default()
        }
    }

    /// Leaves an open stream in place, or opens one.
    pub(crate) async fn ensure(&mut self, machine: &str) -> Result<()> {
        // Between requests the far side says nothing: readable means it has gone.
        if let Some(stream) = &self.stream {
            let idle = matches!(stream.try_read(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
            if idle {
                return Ok(());
            }
            self.stream = None;
        }
        if let Some(child) = &mut self.tunnel {
            if child.try_wait()?.is_some() {
                self.tunnel = None;
                self.at = None;
            }
        }
        if self.at.is_none() {
            let token = token().await?;
            self.id = pick(&devices(&token).await?, machine)?;
            let (child, at) = tunnel(self.id.as_str(), &organisation(&token)?).await?;
            self.tunnel = Some(child);
            self.at = Some(at);
        }
        let at = self.at.context("no tunnel")?;
        let end = Instant::now() + OPEN;
        loop {
            let tried = tokio::time::timeout(ANSWER, dial(at, self.id.as_str(), self.caller));
            match tried.await.unwrap_or_else(|_| bail!("no answer")) {
                Ok(stream) => {
                    self.stream = Some(stream);
                    return Ok(());
                }
                // Another of the login's computers answered: the next try may
                // reach the right one.
                Err(e) if e.to_string().starts_with(ELSEWHERE) && Instant::now() < end => {}
                Err(e) => bail!("cannot reach `{machine}`: {e}"),
            }
        }
    }

    /// One request on the open stream. A request is sent once: after a failure
    /// the stream is dropped and the next call opens another.
    pub(crate) async fn ask(&mut self, action: &str, args: &Value) -> Result<Value> {
        let mut stream = self.stream.take().context("no circuit")?;
        let request = Frame::new(
            frame::ROUTE,
            format!("agent/p{}", std::process::id()),
            "desktop/computer",
            encode(action, &[("args".into(), args.to_string())]),
        );
        let (answer, picture) = tokio::time::timeout(ANSWER, async {
            stream.write_all(&request.encode()).await?;
            let answer = loop {
                let f = read(&mut stream).await?;
                if f.typ == frame::RESPONSE {
                    break f.payload;
                }
            };
            // A watch is answered with how things stand, and the picture follows.
            // It is not taken as seen, so nothing more is pushed.
            let watching = action == "watch" && opened(&answer).is_ok();
            let picture = match watching {
                true => Some(picture(&mut stream).await?),
                false => None,
            };
            anyhow::Ok((answer, picture))
        })
        .await
        .map_err(|_| anyhow!("the computer did not answer"))??;
        // A watch ends with its circuit: its picture is never taken, so the next
        // watch on the same one would be sent nothing.
        if picture.is_none() {
            self.stream = Some(stream);
        }
        let mut data = opened(&answer)?;
        if let Some(picture) = picture {
            data["picture"] = json!(base64::engine::general_purpose::STANDARD.encode(picture));
        }
        Ok(data)
    }
}

async fn read(stream: &mut TcpStream) -> Result<Frame> {
    Frame::read(stream)
        .await?
        .ok_or_else(|| anyhow!("the computer closed the circuit"))
}

/// The first picture pushed after a watch: the whole screen, one JPEG.
async fn picture(stream: &mut TcpStream) -> Result<Vec<u8>> {
    loop {
        let f = read(stream).await?;
        if f.typ != frame::EVENT {
            continue;
        }
        match View::read(&f.payload) {
            Some((View::Frame { .. }, jpeg)) => return Ok(jpeg.to_vec()),
            Some((View::Gone(why), _)) => bail!("{why}"),
            _ => {}
        }
    }
}

/// The data of a response.
fn opened(payload: &[u8]) -> Result<Value> {
    let mut envelope: Value = serde_json::from_slice(payload)?;
    if envelope["ok"] != true {
        bail!("{}", envelope["error"].as_str().unwrap_or("refused"));
    }
    Ok(envelope["data"].take())
}

/// Asks the daemon on the far side for its seat.
async fn dial(at: SocketAddr, id: &str, caller: Caller) -> Result<TcpStream> {
    let mut stream = TcpStream::connect(at).await?;
    stream.set_nodelay(true)?;
    let ask = format!("GET /v1/computer/dial HTTP/1.1\r\nUpgrade: zapd\r\nConnection: Upgrade\r\nCaller: {}\r\nComputer: {id}\r\n\r\n", caller.header());
    stream.write_all(ask.as_bytes()).await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 4096 {
            bail!("not a door");
        }
        // The tunnel hangs up when nothing answers to the name.
        head.push(stream.read_u8().await.context("it is not online")?);
    }
    let head = String::from_utf8_lossy(&head);
    if !head.starts_with("HTTP/1.1 101 ") {
        bail!("{}", head.lines().next().unwrap_or_default());
    }
    Ok(stream)
}

/// The organisation the signed-in token speaks for.
fn organisation(token: &str) -> Result<String> {
    let claims = token.trim().split('.').nth(1).context("not a token")?;
    let claims =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(claims.trim_end_matches('='))?;
    let claims: Value = serde_json::from_slice(&claims)?;
    let owner = claims["owner"].as_str().filter(|o| !o.is_empty());
    Ok(owner
        .context("the token names no organisation")?
        .to_string())
}

/// The signed-in person's token.
pub(crate) async fn token() -> Result<String> {
    let out = Command::new("hanzo")
        .args(["auth", "token"])
        .output()
        .await
        .context("run `hanzo auth token`")?;
    if !out.status.success() {
        bail!(
            "not signed in: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn fleet_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let built = reqwest::Client::builder()
        .timeout(ANSWER)
        .build()
        .context("build fleet HTTP client")?;
    Ok(CLIENT.get_or_init(|| built))
}

/// The linked devices, as `/v1/devices` lists them.
pub(crate) async fn devices(token: &str) -> Result<Value> {
    let api = std::env::var("HANZO_API_URL").unwrap_or_else(|_| "https://api.hanzo.ai".into());
    let answer = fleet_http_client()?
        .get(format!("{api}/v1/devices"))
        .bearer_auth(token)
        .timeout(ANSWER)
        .send()
        .await
        .context("list the computers")?;
    if !answer.status().is_success() {
        bail!("list the computers: HTTP {}", answer.status().as_u16());
    }
    Ok(serde_json::from_slice(&answer.bytes().await?)?)
}

/// Every computer of the organisation.
pub async fn computers() -> Result<Vec<Device>> {
    Ok(rows(&devices(&token().await?).await?))
}

/// Waits for the tunnel to say it listens, and reads on for as long as it runs.
async fn ready(log: impl AsyncRead + Unpin + Send + 'static) -> Result<()> {
    let mut lines = BufReader::new(log).lines();
    let mut last = String::new();
    while let Some(line) = lines.next_line().await? {
        let said: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        let said = said["msg"].as_str().unwrap_or(&line);
        if said == "service is listening" {
            tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
            return Ok(());
        }
        last = said.to_string();
    }
    bail!("the network could not be joined: {last}")
}

/// A `hanzo-zt` that carries a loopback port to the computer's service, once it
/// does.
async fn tunnel(id: &str, org: &str) -> Result<(Child, SocketAddr)> {
    // A port that is free now; the tunnel takes it next.
    let at = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let mut child = Command::new("hanzo-zt")
        .args(["tunnel", "proxy"])
        .arg(format!(
            "{}-computer.{org}:{}",
            id.replace('_', "-"),
            at.port()
        ))
        .args(["--bind", "127.0.0.1", "--dial-only", "--cli-agent=false"])
        .args([
            "--controller",
            CONTROLLER,
            "--token-command",
            "hanzo auth token",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("run `hanzo-zt`")?;
    let log = child.stderr.take().context("no log")?;
    (tokio::time::timeout(OPEN, ready(log)).await)
        .context("the network took too long to join")??;
    Ok((child, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// A door and seat in one: answers each dial, echoes the action it was
    /// asked for, and hangs up after `served` requests.
    async fn far(served: usize) -> SocketAddr {
        let on = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = on.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = on.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(s.read_u8().await.unwrap());
                }
                assert!(String::from_utf8_lossy(&head).contains("\r\nCaller: agent\r\n"));
                s.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                    .await
                    .unwrap();
                for _ in 0..served {
                    let Ok(Some(f)) = Frame::read(&mut s).await else {
                        break;
                    };
                    let n = u16::from_le_bytes([f.payload[0], f.payload[1]]) as usize;
                    let action = String::from_utf8_lossy(&f.payload[2..2 + n]).into_owned();
                    let envelope = json!({"ok": action != "no", "data": {"did": action}, "error": "refused here"}).to_string();
                    let payload = envelope.into_bytes();
                    let reply = Frame::new(frame::RESPONSE, "", f.from.clone(), payload);
                    s.write_all(&reply.encode()).await.unwrap();
                    if action == "watch" {
                        let whole = View::Frame {
                            at: 1,
                            w: 1,
                            h: 1,
                            parts: Vec::new(),
                        };
                        let pushed = Frame::new(frame::EVENT, "", f.from, whole.write(b"jpg"));
                        s.write_all(&pushed.encode()).await.unwrap();
                    }
                }
            }
        });
        at
    }

    async fn run(link: &mut Link, action: &str) -> Result<Value> {
        link.ensure("isis").await?;
        link.ask(action, &json!({})).await
    }

    #[tokio::test]
    async fn one_circuit_serves_requests_and_opens_again_after_it_drops() {
        let mut link = Link {
            id: Id::parse("dev_a").unwrap(),
            at: Some(far(2).await),
            ..Link::default()
        };
        let circuit = |link: &Link| link.stream.as_ref().unwrap().local_addr().unwrap();
        assert_eq!(run(&mut link, "click").await.unwrap()["did"], "click");
        let first = circuit(&link);
        let refused = run(&mut link, "no").await.unwrap_err();
        assert_eq!(refused.to_string(), "refused here");
        assert_eq!(circuit(&link), first);
        // Hung up after two: the next opens another.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(run(&mut link, "type").await.unwrap()["did"], "type");
        assert_ne!(circuit(&link), first);
        // A watch leaves no circuit behind, so the next one is sent its picture.
        for _ in 0..2 {
            assert_eq!(run(&mut link, "watch").await.unwrap()["picture"], "anBn");
            assert!(link.stream.is_none());
        }
    }

    /// Two computers of one login behind one name on the network: connections
    /// land on each in turn, and each answers only for itself.
    async fn shared() -> SocketAddr {
        let on = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = on.local_addr().unwrap();
        tokio::spawn(async move {
            for mine in ["dev_b", "dev_a"].into_iter().cycle() {
                let (mut s, _) = on.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(s.read_u8().await.unwrap());
                }
                if !String::from_utf8_lossy(&head).contains(&format!("\r\nComputer: {mine}\r\n")) {
                    s.write_all(b"HTTP/1.1 421 Misdirected Request\r\n\r\n")
                        .await
                        .unwrap();
                    continue;
                }
                s.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                    .await
                    .unwrap();
                let f = Frame::read(&mut s).await.unwrap().unwrap();
                let envelope = json!({"ok": true, "data": {"on": mine}}).to_string();
                let reply = Frame::new(frame::RESPONSE, "", f.from, envelope.into_bytes());
                s.write_all(&reply.encode()).await.unwrap();
            }
        });
        at
    }

    /// A computer that is off: the tunnel takes each connection and drops it.
    #[tokio::test]
    async fn a_computer_that_is_off_is_dialled_once() {
        let on = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut link = Link {
            id: Id::parse("dev_a").unwrap(),
            at: Some(on.local_addr().unwrap()),
            ..Link::default()
        };
        let dialled = tokio::spawn(async move {
            let mut count = 0;
            let quiet = Duration::from_millis(300);
            while let Ok(taken) = tokio::time::timeout(quiet, on.accept()).await {
                drop(taken);
                count += 1;
            }
            count
        });
        let why = link.ensure("isis").await.unwrap_err().to_string();
        assert_eq!(why, "cannot reach `isis`: it is not online");
        assert_eq!(dialled.await.unwrap(), 1);
    }

    #[tokio::test]
    async fn the_tunnel_is_used_once_it_says_it_listens() {
        let log = concat!(
            "{\"msg\":\"signing in\"}\n",
            "{\"msg\":\"service is listening\",\"addr\":\"127.0.0.1:1\"}\n"
        );
        ready(log.as_bytes()).await.unwrap();
        let why = ready(&b"{\"msg\":\"signed out\"}\n"[..]).await.unwrap_err();
        assert!(why.to_string().ends_with("signed out"), "{why}");
    }

    #[tokio::test]
    async fn an_act_reaches_only_the_computer_it_names() {
        let at = shared().await;
        for id in ["dev_a", "dev_b"] {
            let mut link = Link {
                id: Id::parse(id).unwrap(),
                at: Some(at),
                ..Link::default()
            };
            assert_eq!(run(&mut link, "click").await.unwrap()["on"], id);
        }
    }

    #[test]
    fn the_organisation_is_the_tokens_owner() {
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"owner":"acme"}"#);
        assert_eq!(organisation(&format!("h.{claims}.s\n")).unwrap(), "acme");
        assert!(organisation("opaque").is_err());
    }

    /// Takes one dial, answers it with `status` and drops the circuit after one
    /// request; gives back what the dial said.
    async fn once(status: &'static str) -> (SocketAddr, tokio::task::JoinHandle<String>) {
        let on = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = on.local_addr().unwrap();
        let asked = tokio::spawn(async move {
            let (mut s, _) = on.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(s.read_u8().await.unwrap());
            }
            s.write_all(format!("{status}\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let _ = Frame::read(&mut s).await;
            String::from_utf8_lossy(&head).into_owned()
        });
        (at, asked)
    }

    fn dialling(caller: Caller, at: SocketAddr) -> Link {
        Link {
            id: Id::parse("dev_a").unwrap(),
            at: Some(at),
            ..Link::new(caller)
        }
    }

    #[tokio::test]
    async fn a_person_is_told_to_the_far_computer_as_a_person() {
        let (at, asked) = once("HTTP/1.1 101 Switching Protocols").await;
        let mut link = dialling(Caller::Person, at);
        link.ensure("isis").await.unwrap();
        drop(link);
        let head = asked.await.unwrap();
        assert!(head.contains("\r\nCaller: person\r\n"), "{head}");
    }

    #[tokio::test]
    async fn a_far_side_that_refuses_the_dial_leaves_no_circuit() {
        let (at, _asked) = once("HTTP/1.1 403 Forbidden").await;
        let mut link = dialling(Caller::Agent, at);
        let why = link.ensure("isis").await.unwrap_err().to_string();
        assert_eq!(why, "cannot reach `isis`: HTTP/1.1 403 Forbidden");
        assert!(link.stream.is_none());
    }

    #[tokio::test]
    async fn a_request_that_fails_is_sent_once_and_its_circuit_dropped() {
        let (at, _asked) = once("HTTP/1.1 101 Switching Protocols").await;
        let mut link = dialling(Caller::Agent, at);
        link.ensure("isis").await.unwrap();
        assert!(link.ask("type", &json!({})).await.is_err());
        assert!(link.stream.is_none());
        let again = link.ask("type", &json!({})).await.unwrap_err();
        assert_eq!(again.to_string(), "no circuit");
    }

    #[test]
    fn a_token_that_names_no_organisation_dials_nothing() {
        let token = |claims: &str| {
            let claims = base64::engine::general_purpose::URL_SAFE.encode(claims);
            format!("h.{claims}.s")
        };
        assert_eq!(organisation(&token(r#"{"owner":"ab"}"#)).unwrap(), "ab");
        for claims in [r#"{"owner":""}"#, r#"{"sub":"z"}"#, r#"{"owner":7}"#] {
            assert!(organisation(&token(claims)).is_err(), "{claims}");
        }
    }
}
