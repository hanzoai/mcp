//! A person at another computer: its screen, terminals and sound pushed to
//! them, what they do sent back. One circuit; typed [`Command`]s in, [`Saw`]s
//! out. A picture is followed by the next only after [`Command::Seen`].

use crate::door::Link;
use crate::watch::SILENT;
use crate::{encode, Caller, View};
use anyhow::Result;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::{channel, Receiver, UnboundedReceiver, UnboundedSender};
use zapd::frame::{self, Frame};

/// The first byte of a sound packet.
const SOUND: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// What the person does. Points are the far screen's.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Command {
    Move {
        x: i32,
        y: i32,
    },
    Click {
        x: i32,
        y: i32,
        button: Button,
    },
    Scroll {
        x: i32,
        y: i32,
        amount: i32,
    },
    Type {
        text: String,
    },
    Press {
        key: String,
    },
    Hotkey {
        keys: Vec<String>,
    },
    /// A request in words, for the far Autopilot.
    Ask {
        text: String,
    },
    Stop,
    /// Show the screen, its pictures' long edge `edge` pixels at most. Sent
    /// again when that changes.
    Watch {
        edge: u32,
    },
    /// The last picture is drawn.
    Seen,
    /// Hear what that computer plays, or no longer.
    Hear {
        on: bool,
    },
}

/// Packets of the person's voice that may wait; more are dropped, not queued
/// ahead of what comes after.
pub const VOICE: usize = 10;

impl Command {
    /// The seat's action and arguments.
    fn payload(&self) -> Vec<u8> {
        let (action, args) = match self {
            Command::Move { x, y } => ("move", json!({"x": x, "y": y})),
            Command::Click { x, y, button } => {
                let button = match button {
                    Button::Left => "left",
                    Button::Right => "right",
                    Button::Middle => "middle",
                };
                ("click", json!({"x": x, "y": y, "button": button}))
            }
            Command::Scroll { x, y, amount } => {
                ("scroll", json!({"x": x, "y": y, "amount": amount}))
            }
            Command::Type { text } => ("type", json!({"text": text})),
            Command::Press { key } => ("press", json!({"key": key})),
            Command::Hotkey { keys } => ("hotkey", json!({"keys": keys})),
            Command::Ask { text } => ("ask", json!({"text": text})),
            Command::Stop => ("stop", json!({})),
            Command::Watch { edge } => ("watch", json!({"edge": edge})),
            Command::Seen => ("seen", json!({})),
            Command::Hear { on } => {
                let from: &[&str] = if *on { &["speaker"] } else { &[] };
                ("sound", json!({"from": from}))
            }
        };
        encode(action, &[("args".into(), args.to_string())])
    }
}

/// `play` with one packet of voice, which is bytes and not text.
fn say(packet: &[u8]) -> Vec<u8> {
    let mut b = encode("play", &[("args".into(), "{}".into())]);
    // Two parameters, not one: the count follows the action.
    let count = 2 + "play".len();
    b[count..count + 2].copy_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&5u16.to_le_bytes());
    b.extend_from_slice(b"sound");
    b.extend_from_slice(&(packet.len() as u32).to_le_bytes());
    b.extend_from_slice(packet);
    b
}

/// One changed rectangle of the picture, a JPEG in base64.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Picture {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub jpeg: String,
}

/// What the far computer shows the person.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "saw", rename_all = "snake_case")]
pub enum Saw {
    /// Mode, paused, held steps, windows and the screen.
    Seat {
        seat: Value,
    },
    /// Draw the parts on a picture `w` by `h`, then say `seen`.
    Frame {
        at: u64,
        w: u32,
        h: u32,
        parts: Vec<Picture>,
    },
    Terminals {
        terminals: Vec<Value>,
    },
    /// Something asked was not done.
    Refused {
        why: String,
    },
    /// The circuit is over.
    Lost {
        why: String,
    },
    /// One packet to play here.
    #[serde(skip)]
    Sound(Vec<u8>),
}

/// What a frame from the seat says, and whether it is taken as seen at once.
fn saw(f: &Frame) -> Option<(Saw, bool)> {
    if f.typ == frame::RESPONSE {
        let mut envelope: Value = serde_json::from_slice(&f.payload).ok()?;
        if envelope["ok"] != true {
            let why = envelope["error"].as_str().unwrap_or("refused").to_string();
            return Some((Saw::Refused { why }, false));
        }
        return match envelope["data"].take() {
            Value::Array(terminals) => Some((Saw::Terminals { terminals }, false)),
            seat if seat.get("screen").is_some() => Some((Saw::Seat { seat }, false)),
            _ => None,
        };
    }
    if f.typ != frame::EVENT {
        return None;
    }
    if f.payload.first() == Some(&SOUND) {
        return Some((Saw::Sound(f.payload.clone()), false));
    }
    let Some((view, mut pictures)) = View::read(&f.payload) else {
        let mut event: Value = serde_json::from_slice(&f.payload).ok()?;
        let lines = event["lines"].take();
        return match (event["event"].as_str(), lines) {
            (Some("lines"), Value::Array(terminals)) => Some((Saw::Terminals { terminals }, false)),
            _ => None,
        };
    };
    Some(match view {
        // Nothing to draw, so it is taken here.
        View::Seat(seat) => (Saw::Seat { seat }, true),
        View::Gone(why) => (Saw::Lost { why }, false),
        View::Frame { at, w, h, parts } => {
            let mut drawn = Vec::with_capacity(parts.len());
            for part in parts {
                let (jpeg, rest) = pictures.split_at_checked(part.len as usize)?;
                pictures = rest;
                drawn.push(Picture {
                    x: part.x,
                    y: part.y,
                    w: part.w,
                    h: part.h,
                    jpeg: base64::engine::general_purpose::STANDARD.encode(jpeg),
                });
            }
            let parts = drawn;
            (Saw::Frame { at, w, h, parts }, false)
        }
    })
}

fn request(payload: Vec<u8>) -> Vec<u8> {
    let me = format!("agent/p{}", std::process::id());
    Frame::new(frame::ROUTE, me, "desktop/computer", payload).encode()
}

async fn send<W: AsyncWrite + Unpin>(
    to: &mut W,
    command: &Command,
    within: Duration,
) -> Result<()> {
    let request = request(command.payload());
    tokio::time::timeout(within, to.write_all(&request))
        .await
        .map_err(|_| anyhow::anyhow!("the computer stopped taking input"))??;
    Ok(())
}

/// Serves one open circuit until the person leaves (`commands` closes), nobody
/// takes what is seen, or the computer is silent for `silent`.
async fn serve<S>(
    stream: S,
    mut commands: UnboundedReceiver<Command>,
    mut voice: Receiver<Vec<u8>>,
    to: &UnboundedSender<Saw>,
    silent: Duration,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    for action in ["events", "terminals"] {
        let asked = encode(action, &[("args".into(), "{}".into())]);
        writer.write_all(&request(asked)).await?;
    }
    // A frame read is never dropped half way, so reading has a task of its own.
    let (inbound, mut frames) = channel(4);
    let read = tokio::spawn(async move {
        loop {
            let next = match tokio::time::timeout(silent, Frame::read(&mut reader)).await {
                Ok(Ok(Some(f))) => Ok(f),
                Ok(Ok(None)) => Err("the computer closed the connection".to_string()),
                Ok(Err(e)) => Err(format!("the connection broke: {e}")),
                Err(_) => Err("the computer stopped answering".to_string()),
            };
            let last = next.is_err();
            if inbound.send(next).await.is_err() || last {
                break;
            }
        }
    });
    let done: Result<()> = async {
        loop {
            // What the person does goes ahead of their voice and of what arrives.
            tokio::select! {
                biased;
                command = commands.recv() => {
                    let Some(mut command) = command else {
                        return Ok(());
                    };
                    // Of pointer moves that waited, only the newest goes.
                    while matches!(command, Command::Move { .. }) {
                        let Ok(next) = commands.try_recv() else {
                            break;
                        };
                        if !matches!(next, Command::Move { .. }) {
                            send(&mut writer, &command, silent).await?;
                        }
                        command = next;
                    }
                    send(&mut writer, &command, silent).await?;
                }
                Some(packet) = voice.recv() => {
                    let said = request(say(&packet));
                    tokio::time::timeout(silent, writer.write_all(&said))
                        .await
                        .map_err(|_| anyhow::anyhow!("the computer stopped taking input"))??;
                }
                f = frames.recv() => match f {
                    Some(Ok(f)) => {
                        let Some((saw, take)) = saw(&f) else { continue };
                        if take {
                            send(&mut writer, &Command::Seen, silent).await?;
                        }
                        let lost = matches!(saw, Saw::Lost { .. });
                        if to.send(saw).is_err() || lost {
                            return Ok(());
                        }
                    }
                    Some(Err(why)) => anyhow::bail!(why),
                    None => return Ok(()),
                },
            }
        }
    }
    .await;
    read.abort();
    done
}

/// Visits `machine` as the person until `commands` closes. A circuit that
/// cannot be opened, or ends on its own, is said as [`Saw::Lost`].
pub async fn visit(
    machine: &str,
    commands: UnboundedReceiver<Command>,
    voice: Receiver<Vec<u8>>,
    to: UnboundedSender<Saw>,
) {
    // The tunnel lives as long as the link.
    let mut link = Link::new(Caller::Person);
    let served = async {
        link.ensure(machine).await?;
        let stream = link
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("no circuit"))?;
        serve(stream, commands, voice, &to, SILENT).await
    };
    if let Err(e) = served.await {
        // Nobody is left to tell once `to` is closed.
        let _ = to.send(Saw::Lost {
            why: format!("{e:#}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Part;
    use tokio::io::{duplex, DuplexStream};
    use tokio::sync::mpsc::unbounded_channel;

    const SOON: Duration = Duration::from_secs(10);

    /// The action of a request.
    async fn asked(far: &mut DuplexStream) -> String {
        let f = tokio::time::timeout(SOON, Frame::read(far))
            .await
            .expect("a request")
            .unwrap()
            .unwrap();
        let n = u16::from_le_bytes([f.payload[0], f.payload[1]]) as usize;
        String::from_utf8_lossy(&f.payload[2..2 + n]).into_owned()
    }

    async fn says(far: &mut DuplexStream, typ: u8, payload: Vec<u8>) {
        let f = Frame::new(typ, "", "agent", payload);
        far.write_all(&f.encode()).await.unwrap();
    }

    type Circuit = (
        DuplexStream,
        UnboundedSender<Command>,
        tokio::sync::mpsc::Sender<Vec<u8>>,
        UnboundedReceiver<Saw>,
    );

    async fn circuit(silent: Duration) -> Circuit {
        let (near, mut far) = duplex(1 << 16);
        let (commands, taken) = unbounded_channel();
        let (voice, spoken) = channel(VOICE);
        let (to, seen) = unbounded_channel();
        tokio::spawn(async move {
            if let Err(e) = serve(near, taken, spoken, &to, silent).await {
                let _ = to.send(Saw::Lost { why: e.to_string() });
            }
        });
        for action in ["events", "terminals"] {
            assert_eq!(asked(&mut far).await, action);
        }
        (far, commands, voice, seen)
    }

    #[tokio::test]
    async fn what_is_pushed_is_seen_and_what_is_done_is_sent() {
        let (mut far, commands, _voice, mut seen) = circuit(SOON).await;
        commands.send(Command::Watch { edge: 1600 }).unwrap();
        assert_eq!(asked(&mut far).await, "watch");
        let answer = json!({"ok": true, "data": {"mode": "manual", "screen": {"w": 4, "h": 2}}});
        says(&mut far, frame::RESPONSE, answer.to_string().into_bytes()).await;
        assert!(matches!(seen.recv().await, Some(Saw::Seat { .. })));
        let part = |len| Part {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            len,
        };
        let view = View::Frame {
            at: 7,
            w: 4,
            h: 2,
            parts: vec![part(3), part(2)],
        };
        says(&mut far, frame::EVENT, view.write(b"abcde")).await;
        let Some(Saw::Frame { at: 7, parts, .. }) = seen.recv().await else {
            panic!("no frame");
        };
        let jpegs: Vec<&str> = parts.iter().map(|p| p.jpeg.as_str()).collect();
        assert_eq!(jpegs, ["YWJj", "ZGU="]);
        // Drawn, so seen is said by the person's side; state is taken here.
        commands.send(Command::Seen).unwrap();
        assert_eq!(asked(&mut far).await, "seen");
        let state = View::Seat(json!({"mode": "cowork"}));
        says(&mut far, frame::EVENT, state.write(&[])).await;
        assert_eq!(asked(&mut far).await, "seen");
        assert!(matches!(seen.recv().await, Some(Saw::Seat { .. })));
        let lines = json!({"event": "lines", "lines": [{"id": "p-1"}]});
        says(&mut far, frame::EVENT, lines.to_string().into_bytes()).await;
        assert!(
            matches!(seen.recv().await, Some(Saw::Terminals { terminals }) if terminals.len() == 1)
        );
        says(&mut far, frame::EVENT, vec![SOUND, 0, 9]).await;
        assert_eq!(seen.recv().await, Some(Saw::Sound(vec![SOUND, 0, 9])));
        // Moves that waited go as one; the order of the rest is kept.
        for x in [1, 2, 3] {
            commands.send(Command::Move { x, y: 0 }).unwrap();
        }
        commands
            .send(Command::Press {
                key: "enter".into(),
            })
            .unwrap();
        assert_eq!(asked(&mut far).await, "move");
        assert_eq!(asked(&mut far).await, "press");
        // Leaving closes the circuit.
        drop(commands);
        assert_eq!(seen.recv().await, None);
    }

    #[tokio::test]
    async fn a_dropped_circuit_and_a_stalled_one_say_why() {
        let (far, _commands, _voice, mut seen) = circuit(SOON).await;
        drop(far);
        assert!(matches!(seen.recv().await, Some(Saw::Lost { why }) if why.contains("closed")));
        let (_far, _commands, _voice, mut seen) = circuit(Duration::from_millis(100)).await;
        assert!(matches!(seen.recv().await, Some(Saw::Lost { why }) if why.contains("stopped")));
    }

    #[tokio::test]
    async fn a_click_goes_ahead_of_waiting_voice_and_voice_past_the_queue_is_dropped() {
        let (mut far, commands, voice, _seen) = circuit(SOON).await;
        let taken = (0..VOICE * 3)
            .filter(|_| voice.try_send(vec![SOUND, 7]).is_ok())
            .count();
        assert_eq!(taken, VOICE);
        let (x, y, button) = (1, 2, Button::Left);
        commands.send(Command::Click { x, y, button }).unwrap();
        assert_eq!(asked(&mut far).await, "click");
        assert_eq!(asked(&mut far).await, "play");
    }

    #[test]
    fn voice_is_play_with_its_packet() {
        let payload = say(&[SOUND, 7]);
        let expected = [
            &[4, 0][..],
            b"play",
            &[2, 0, 4, 0],
            b"args",
            &[2, 0, 0, 0],
            b"{}",
            &[5, 0],
            b"sound",
            &[2, 0, 0, 0, SOUND, 7],
        ]
        .concat();
        assert_eq!(payload, expected);
    }

    #[test]
    fn what_a_person_does_is_asked_of_the_seat_by_name_with_its_arguments() {
        let table = [
            (
                json!({"do": "move", "x": 1, "y": 2}),
                "move",
                json!({"x": 1, "y": 2}),
            ),
            (
                json!({"do": "click", "x": 1, "y": 2, "button": "right"}),
                "click",
                json!({"x": 1, "y": 2, "button": "right"}),
            ),
            (
                json!({"do": "scroll", "x": 1, "y": 2, "amount": -3}),
                "scroll",
                json!({"x": 1, "y": 2, "amount": -3}),
            ),
            (
                json!({"do": "type", "text": "ls"}),
                "type",
                json!({"text": "ls"}),
            ),
            (
                json!({"do": "press", "key": "enter"}),
                "press",
                json!({"key": "enter"}),
            ),
            (
                json!({"do": "hotkey", "keys": ["ctrl", "c"]}),
                "hotkey",
                json!({"keys": ["ctrl", "c"]}),
            ),
            (
                json!({"do": "ask", "text": "hi"}),
                "ask",
                json!({"text": "hi"}),
            ),
            (json!({"do": "stop"}), "stop", json!({})),
            (
                json!({"do": "hear", "on": true}),
                "sound",
                json!({"from": ["speaker"]}),
            ),
            (
                json!({"do": "hear", "on": false}),
                "sound",
                json!({"from": []}),
            ),
        ];
        for (said, action, args) in table {
            let command: Command = serde_json::from_value(said).unwrap();
            let b = command.payload();
            let n = u16::from_le_bytes([b[0], b[1]]) as usize;
            assert_eq!(&b[2..2 + n], action.as_bytes());
            let sent: Value = serde_json::from_slice(&b[n + 14..]).unwrap();
            assert_eq!(sent, args, "{action}");
        }
    }

    #[test]
    fn a_refusal_is_told_and_what_is_not_understood_is_left_out() {
        let heard = |typ, payload: &str| saw(&Frame::new(typ, "", "agent", payload.into()));
        let refused = |why: &str| Some((Saw::Refused { why: why.into() }, false));
        assert_eq!(
            heard(frame::RESPONSE, r#"{"ok":false,"error":"held"}"#),
            refused("held")
        );
        assert_eq!(
            heard(frame::RESPONSE, r#"{"ok":false}"#),
            refused("refused")
        );
        for (typ, payload) in [
            (frame::RESPONSE, r#"{"ok":true,"data":{"held":1}}"#),
            (frame::RESPONSE, "not json"),
            (frame::EVENT, r#"{"event":"goal","lines":[]}"#),
            (frame::EVENT, r#"{"event":"lines"}"#),
            (frame::ROUTE, r#"{"ok":false}"#),
        ] {
            assert_eq!(heard(typ, payload), None, "{payload}");
        }
        let part = Part {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            len: 4,
        };
        let short = View::Frame {
            at: 1,
            w: 1,
            h: 1,
            parts: vec![part],
        };
        let f = Frame::new(frame::EVENT, "", "agent", short.write(b"abc"));
        assert_eq!(saw(&f), None);
    }

    #[tokio::test]
    async fn a_screen_that_can_no_longer_be_watched_ends_the_visit() {
        let (mut far, _commands, _voice, mut seen) = circuit(SOON).await;
        let gone = View::Gone("locked".into());
        says(&mut far, frame::EVENT, gone.write(&[])).await;
        let why = "locked".into();
        assert_eq!(seen.recv().await, Some(Saw::Lost { why }));
        assert_eq!(seen.recv().await, None);
    }
}
