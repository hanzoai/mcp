//! The seat of another computer of the organisation, reached over the
//! zero-trust network. One circuit per computer: opened on first use, kept, and
//! opened again after it drops.
//!
//! `hanzo-zt` listens on a loopback port and carries each connection to the
//! computer's service; the daemon there joins it to the seat, and the seat's
//! own frames follow.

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
/// How long one answer may take; a `watch` is held 5 s.
const ANSWER: Duration = Duration::from_secs(15);

/// One computer's circuit.
#[derive(Default)]
struct Link {
    /// Where the tunnel to it listens.
    at: Option<SocketAddr>,
    tunnel: Option<Child>,
    stream: Option<TcpStream>,
}

type Links = Mutex<HashMap<String, Arc<tokio::sync::Mutex<Link>>>>;

/// Does `action` on the computer named `machine` and gives back its data.
pub async fn ask(machine: &str, action: &str, args: &Value) -> Result<Value> {
    static LINKS: OnceLock<Links> = OnceLock::new();
    let label = !machine.is_empty()
        && machine.len() <= 63
        && machine
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !label {
        bail!("`{machine}` is not a computer's name");
    }
    let link = LINKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(machine.to_string())
        .or_default()
        .clone();
    let mut link = link.lock().await;
    link.ensure(machine).await?;
    link.ask(action, args).await
}

impl Link {
    /// Leaves an open stream in place, or opens one.
    async fn ensure(&mut self, machine: &str) -> Result<()> {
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
            let (child, at) = tunnel(machine).await?;
            self.tunnel = Some(child);
            self.at = Some(at);
        }
        let at = self.at.context("no tunnel")?;
        let end = Instant::now() + OPEN;
        loop {
            match tokio::time::timeout(ANSWER, dial(at)).await {
                Ok(Ok(stream)) => {
                    self.stream = Some(stream);
                    return Ok(());
                }
                // The tunnel is still logging in, or nothing hosts the name yet.
                failed if Instant::now() >= end => {
                    let why = match failed {
                        Ok(Err(e)) => e.to_string(),
                        _ => "no answer".into(),
                    };
                    bail!("cannot reach `{machine}`: {why}");
                }
                _ => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    /// One request on the open stream. A request is sent once: after a failure
    /// the stream is dropped and the next call opens another.
    async fn ask(&mut self, action: &str, args: &Value) -> Result<Value> {
        let mut stream = self.stream.take().context("no circuit")?;
        let request = Frame::new(
            frame::ROUTE,
            format!("agent/p{}", std::process::id()),
            "desktop/computer",
            crate::zap::encode(action, &[("args".into(), args.to_string())]),
        );
        let payload = tokio::time::timeout(ANSWER, async {
            stream.write_all(&request.encode()).await?;
            loop {
                match Frame::read(&mut stream).await? {
                    Some(f) if f.typ == frame::RESPONSE => return Ok(f.payload),
                    Some(_) => {}
                    None => return Err(anyhow!("the computer closed the circuit")),
                }
            }
        })
        .await
        .map_err(|_| anyhow!("the computer did not answer"))??;
        self.stream = Some(stream);
        opened(action, &payload)
    }
}

/// The data of a response; a `watch` carries its picture after the envelope.
fn opened(action: &str, payload: &[u8]) -> Result<Value> {
    let (envelope, picture) = if action == "watch" {
        let n = payload.get(..4).context("a short answer")?;
        let n = u32::from_le_bytes(n.try_into()?) as usize;
        let envelope = payload.get(4..4 + n).context("a short answer")?;
        (envelope, &payload[4 + n..])
    } else {
        (payload, &payload[..0])
    };
    let mut envelope: Value = serde_json::from_slice(envelope)?;
    if envelope["ok"] != true {
        bail!("{}", envelope["error"].as_str().unwrap_or("refused"));
    }
    let mut data = envelope["data"].take();
    if !picture.is_empty() {
        data["picture"] = json!(base64::engine::general_purpose::STANDARD.encode(picture));
    }
    Ok(data)
}

/// Asks the daemon on the far side for its seat.
async fn dial(at: SocketAddr) -> Result<TcpStream> {
    let mut stream = TcpStream::connect(at).await?;
    stream.set_nodelay(true)?;
    let ask = "GET /v1/computer/dial HTTP/1.1\r\nUpgrade: zapd\r\nConnection: Upgrade\r\nCaller: agent\r\n\r\n";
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

/// A `hanzo-zt` that carries a loopback port to the computer's service.
async fn tunnel(machine: &str) -> Result<(Child, SocketAddr)> {
    let token = Command::new("hanzo")
        .args(["auth", "token"])
        .output()
        .await
        .context("run `hanzo auth token`")?;
    if !token.status.success() {
        bail!(
            "not signed in: {}",
            String::from_utf8_lossy(&token.stderr).trim()
        );
    }
    let org = organisation(&String::from_utf8_lossy(&token.stdout))?;
    // A port that is free now; the tunnel takes it next.
    let at = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let child = Command::new("hanzo-zt")
        .args(["tunnel", "proxy"])
        .arg(format!("{machine}-computer.{org}:{}", at.port()))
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
                    let mut payload = envelope.into_bytes();
                    if action == "watch" {
                        payload =
                            [&(payload.len() as u32).to_le_bytes()[..], &payload, b"jpg"].concat();
                    }
                    let reply = Frame::new(frame::RESPONSE, "", f.from, payload);
                    s.write_all(&reply.encode()).await.unwrap();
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

    #[test]
    fn the_organisation_is_the_tokens_owner() {
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"owner":"acme"}"#);
        assert_eq!(organisation(&format!("h.{claims}.s\n")).unwrap(), "acme");
        assert!(organisation("opaque").is_err());
    }
}
