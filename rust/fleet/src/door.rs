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

use crate::{encode, Caller, View};
use anyhow::{anyhow, bail, Context as _, Result};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use zapd::frame::{self, Frame};

const CONTROLLER: &str = "https://api.hanzo.ai/v1/zt";
/// How long a circuit may take to open.
const OPEN: Duration = Duration::from_secs(20);
/// How long one answer may take.
const ANSWER: Duration = Duration::from_secs(15);

/// One computer's circuit.
#[derive(Default)]
pub(crate) struct Link {
    /// Who the far side is told dials.
    pub(crate) caller: Caller,
    /// The computer's device id.
    id: String,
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
            let (child, at) = tunnel(&self.id, &organisation(&token)?)?;
            self.tunnel = Some(child);
            self.at = Some(at);
        }
        let at = self.at.context("no tunnel")?;
        let end = Instant::now() + OPEN;
        loop {
            match tokio::time::timeout(ANSWER, dial(at, &self.id, self.caller)).await {
                Ok(Ok(stream)) => {
                    self.stream = Some(stream);
                    return Ok(());
                }
                failed if Instant::now() >= end => {
                    let why = match failed {
                        Ok(Err(e)) => e.to_string(),
                        _ => "no answer".into(),
                    };
                    bail!("cannot reach `{machine}`: {why}");
                }
                // Another of the login's computers answered: the next try may
                // reach the right one, so it goes at once.
                Ok(Err(e)) if e.to_string().starts_with("HTTP/1.1 421 ") => {}
                // The tunnel is still logging in, or nothing hosts the name yet.
                _ => tokio::time::sleep(Duration::from_millis(100)).await,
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
        self.stream = Some(stream);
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
        head.push(stream.read_u8().await?);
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

/// The linked devices, as `/v1/devices` lists them.
pub(crate) async fn devices(token: &str) -> Result<Value> {
    let api = std::env::var("HANZO_API_URL").unwrap_or_else(|_| "https://api.hanzo.ai".into());
    let answer = reqwest::Client::new()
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

/// The device id of the computer called `machine`, by name or by id.
fn pick(list: &Value, machine: &str) -> Result<String> {
    let all = list["devices"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let field = |d: &Value, key: &str| d[key].as_str().unwrap_or_default().to_string();
    let found: Vec<String> = all
        .iter()
        .filter(|d| field(d, "id") == machine || field(d, "name").eq_ignore_ascii_case(machine))
        .map(|d| field(d, "id"))
        .filter(|id| id.starts_with("dev_") && id[4..].bytes().all(|b| b.is_ascii_alphanumeric()))
        .collect();
    match found.as_slice() {
        [id] => Ok(id.clone()),
        [] => {
            let names: Vec<String> = all.iter().map(|d| field(d, "name")).collect();
            bail!("no computer `{machine}`; there are: {}", names.join(", "))
        }
        many => bail!(
            "{} computers are called `{machine}`; name one of: {}",
            many.len(),
            many.join(", ")
        ),
    }
}

/// A `hanzo-zt` that carries a loopback port to the computer's service.
fn tunnel(id: &str, org: &str) -> Result<(Child, SocketAddr)> {
    // A port that is free now; the tunnel takes it next.
    let at = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let child = Command::new("hanzo-zt")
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
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("run `hanzo-zt`")?;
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
            id: "dev_a".into(),
            at: Some(far(3).await),
            ..Link::default()
        };
        assert_eq!(run(&mut link, "click").await.unwrap()["did"], "click");
        let first = link.stream.as_ref().unwrap().local_addr().unwrap();
        assert_eq!(run(&mut link, "watch").await.unwrap()["picture"], "anBn");
        assert_eq!(link.stream.as_ref().unwrap().local_addr().unwrap(), first);
        let refused = run(&mut link, "no").await.unwrap_err();
        assert_eq!(refused.to_string(), "refused here");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(run(&mut link, "type").await.unwrap()["did"], "type");
        assert_ne!(link.stream.as_ref().unwrap().local_addr().unwrap(), first);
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

    #[tokio::test]
    async fn an_act_reaches_only_the_computer_it_names() {
        let at = shared().await;
        for id in ["dev_a", "dev_b"] {
            let mut link = Link {
                id: id.into(),
                at: Some(at),
                ..Link::default()
            };
            assert_eq!(run(&mut link, "click").await.unwrap()["on"], id);
        }
    }

    #[test]
    fn a_computer_is_named_by_the_person_and_found_by_its_id() {
        let list = json!({"devices": [
            {"id": "dev_a1", "name": "isis"},
            {"id": "dev_b2", "name": "Studio"},
            {"id": "dev_c3", "name": "studio"},
        ]});
        assert_eq!(pick(&list, "ISIS").unwrap(), "dev_a1");
        assert_eq!(pick(&list, "dev_b2").unwrap(), "dev_b2");
        assert!(pick(&list, "studio")
            .unwrap_err()
            .to_string()
            .contains("dev_b2, dev_c3"));
        assert!(pick(&list, "ra").unwrap_err().to_string().contains("isis"));
    }

    #[test]
    fn the_organisation_is_the_tokens_owner() {
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"owner":"acme"}"#);
        assert_eq!(organisation(&format!("h.{claims}.s\n")).unwrap(), "acme");
        assert!(organisation("opaque").is_err());
    }
}
