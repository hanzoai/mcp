//! The computer seen and driven from elsewhere: one picture shared by everyone
//! watching, taken only when something changed, and input sent on a connection
//! kept warm. Neither goes through the pilot's planning.

use crate::pilot::{Pilot, Snapshot};
use crate::{Act, Native, Window};
use anyhow::{anyhow, Result};
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, ResizeOptions, Resizer};
use hanzo_computer::{Button, Shot};
use jpeg_encoder::{ColorType, Encoder};
use serde_json::{json, Value};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Connects to the desktop. Each of the two threads has its own.
pub type Desk = Arc<dyn Fn() -> Result<Box<dyn Native>> + Send + Sync>;
/// Takes the response payload.
pub(super) type Reply = Box<dyn FnOnce(Vec<u8>) + Send>;

/// How long a watch is held with nothing new.
const HELD: Duration = Duration::from_secs(5);
/// At most this often is a picture taken.
const EVERY: Duration = Duration::from_millis(250);
/// The longest one wait on the desktop, so a new watcher and the seat's own
/// state are seen soon. Nobody watching, nothing waits.
const SLICE: Duration = Duration::from_millis(30);
/// The picture's long edge, and its size in bytes, at most.
const EDGE: u32 = 1600;
const BYTES: usize = 512 * 1024;

struct Watcher {
    have: u64,
    until: Instant,
    to: Reply,
}

#[derive(Default)]
struct Picture {
    /// Counts every change of the picture or the state.
    view: u64,
    /// The view at which the picture last changed.
    drawn: u64,
    pixels: Vec<u8>,
    jpeg: Vec<u8>,
    size: (i32, i32),
    windows: Vec<Window>,
    state: Value,
    taken: Option<Instant>,
}

/// The watching side: give it a watch, and it answers when there is news.
pub(super) struct Eyes(Sender<(u64, Reply)>);

impl Eyes {
    pub(super) fn start(pilot: Arc<Pilot>, desk: Desk) -> Result<Eyes> {
        let (sender, asked) = channel();
        std::thread::Builder::new()
            .name("watch".into())
            .spawn(move || look(&pilot, &desk, &asked))?;
        Ok(Eyes(sender))
    }

    pub(super) fn watch(&self, have: u64, to: Reply) {
        // The thread ends only with the seat, and then nobody is answered.
        let _ = self.0.send((have, to));
    }
}

/// `u32 n`, `n` bytes of the envelope, then the picture.
fn framed(envelope: &[u8], picture: &[u8]) -> Vec<u8> {
    let n = u32::try_from(envelope.len()).unwrap_or(u32::MAX);
    [&n.to_le_bytes()[..], envelope, picture].concat()
}

/// What the seat holds, as a watcher sees it.
fn state(now: &Snapshot) -> Value {
    let held: Vec<Value> = now.pending.iter().map(super::held).collect();
    json!({"mode": now.mode, "paused": now.paused.is_some(), "held": held})
}

fn look(pilot: &Pilot, desk: &Desk, asked: &Receiver<(u64, Reply)>) {
    let mut native: Option<Box<dyn Native>> = None;
    let mut picture = Picture::default();
    let mut watchers: Vec<Watcher> = Vec::new();
    // Something may have changed since the picture was taken.
    let mut stale = true;
    let watcher = |(have, to)| Watcher {
        have,
        until: Instant::now() + HELD,
        to,
    };
    loop {
        if watchers.is_empty() {
            match asked.recv() {
                Ok(watch) => watchers.push(watcher(watch)),
                Err(_) => return,
            }
        }
        loop {
            match asked.try_recv() {
                Ok(watch) => watchers.push(watcher(watch)),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if native.is_none() {
            native = match desk() {
                Ok(connected) => Some(connected),
                Err(e) => {
                    fail(&mut watchers, &e.to_string());
                    continue;
                }
            };
            stale = true;
        }
        let Some(eye) = native.as_mut() else { continue };
        let now = state(&pilot.snapshot());
        if now != picture.state {
            picture.state = now;
            picture.view += 1;
        }
        // Too soon after the last picture, a change waits its turn.
        let due = picture
            .taken
            .map_or(Duration::ZERO, |at| EVERY.saturating_sub(at.elapsed()));
        if stale && due.is_zero() {
            if let Err(e) = take(eye.as_mut(), &mut picture) {
                fail(&mut watchers, &e.to_string());
                native = None;
                continue;
            }
            stale = false;
        }
        let mut i = 0;
        while i < watchers.len() {
            let w = &watchers[i];
            let news = picture.drawn > 0 && w.have != picture.view;
            if news || Instant::now() >= w.until {
                answer(&picture, watchers.swap_remove(i));
            } else {
                i += 1;
            }
        }
        if watchers.is_empty() {
            continue;
        }
        let wait = if stale { due.min(SLICE) } else { SLICE };
        match eye.wait(wait) {
            Ok(changed) => stale |= changed,
            Err(_) => {
                stale = true;
                std::thread::sleep(wait);
            }
        }
        // Not every change is announced, so a watch about to end looks once more.
        let ending = Instant::now() + SLICE * 2;
        stale |= watchers.iter().any(|w| w.until <= ending)
            && picture.taken.is_none_or(|at| at.elapsed() >= HELD / 2);
    }
}

fn fail(watchers: &mut Vec<Watcher>, why: &str) {
    for watcher in watchers.drain(..) {
        (watcher.to)(framed(&super::envelope(Err(why.to_string())), &[]));
    }
}

fn take(native: &mut dyn Native, picture: &mut Picture) -> Result<()> {
    picture.taken = Some(Instant::now());
    let shot = native.shot(None)?;
    let windows = native.windows()?;
    if shot.rgba != picture.pixels || windows != picture.windows {
        picture.jpeg = jpeg(&shot)?;
        picture.size = native.screen()?;
        picture.pixels = shot.rgba;
        picture.windows = windows;
        picture.view += 1;
        picture.drawn = picture.view;
    }
    Ok(())
}

fn answer(picture: &Picture, watcher: Watcher) {
    // A view from before this seat was taken is behind, whatever its number.
    let changed = picture.drawn > watcher.have || watcher.have > picture.view;
    let mut data = picture.state.clone();
    data["view"] = json!(picture.view);
    data["changed"] = json!(changed);
    data["windows"] = json!(picture.windows);
    data["screen"] = json!({"x": 0, "y": 0, "w": picture.size.0, "h": picture.size.1});
    let jpeg = if changed { &picture.jpeg[..] } else { &[] };
    (watcher.to)(framed(&super::envelope(Ok(data)), jpeg));
}

/// The picture a watcher gets of a shot: a JPEG no longer than 1600 pixels and
/// no larger than 512 KiB.
pub fn jpeg(shot: &Shot) -> Result<Vec<u8>> {
    let long = shot.w.max(shot.h);
    let small;
    let (mut pixels, mut w, mut h) = (&shot.rgba[..], shot.w, shot.h);
    if long > EDGE {
        (w, h) = (
            (shot.w * EDGE / long).max(1),
            (shot.h * EDGE / long).max(1),
        );
        let from = ImageRef::new(shot.w, shot.h, &shot.rgba, PixelType::U8x4)?;
        let mut to = Image::new(w, h, PixelType::U8x4);
        Resizer::new().resize(&from, &mut to, &ResizeOptions::new().use_alpha(false))?;
        small = to.into_vec();
        pixels = &small;
    }
    let (w, h) = (u16::try_from(w)?, u16::try_from(h)?);
    let mut out = Vec::new();
    for quality in [70, 45, 25] {
        out.clear();
        Encoder::new(&mut out, quality).encode(pixels, w, h, ColorType::Rgba)?;
        if out.len() <= BYTES {
            return Ok(out);
        }
    }
    Err(anyhow!("the screen does not fit in one picture"))
}

/// The acting side: acts in the order they arrive, on one connection.
pub(super) struct Hands(Sender<(String, Value, Reply)>);

impl Hands {
    pub(super) fn start(pilot: Arc<Pilot>, desk: Desk) -> Result<Hands> {
        let (sender, asked) = channel();
        std::thread::Builder::new()
            .name("input".into())
            .spawn(move || act(&pilot, &desk, &asked))?;
        Ok(Hands(sender))
    }

    /// Whether `action` is input, which this side takes.
    pub(super) fn does(action: &str) -> bool {
        matches!(
            action,
            "click"
                | "double_click"
                | "right_click"
                | "move"
                | "scroll"
                | "type"
                | "press"
                | "hotkey"
                | "focus_window"
        )
    }

    pub(super) fn send(&self, action: String, args: Value, to: Reply) {
        let _ = self.0.send((action, args, to));
    }
}

fn act(pilot: &Pilot, desk: &Desk, asked: &Receiver<(String, Value, Reply)>) {
    // Connected before the first act, so no act waits for it.
    let mut native = desk().ok();
    while let Ok((action, args, to)) = asked.recv() {
        let done = (|| -> Result<(), String> {
            // While the system's question is up nothing is sent, so no act can
            // press its buttons.
            if pilot.asking() {
                return Err("a question is waiting on this computer's screen".into());
            }
            if native.is_none() {
                native = Some(desk().map_err(|e| e.to_string())?);
            }
            let Some(hand) = native.as_mut() else {
                return Err("the desktop cannot be reached".into());
            };
            let act = input(hand.as_mut(), &action, &args)?;
            hand.act(&act).map_err(|e| e.to_string())
        })();
        to(super::envelope(done.map(|()| json!({}))));
    }
}

/// The act an action and its arguments name. Points are the desktop's.
fn input(native: &mut dyn Native, action: &str, args: &Value) -> Result<Act, String> {
    let number = |key: &str| {
        args.get(key)
            .and_then(Value::as_f64)
            .map(|n| n.round() as i32)
            .ok_or_else(|| format!("`{key}` is a number"))
    };
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("`{key}` is text"))
    };
    let click = |button, count| -> Result<Act, String> {
        Ok(Act::Click {
            x: number("x")?,
            y: number("y")?,
            button,
            count,
        })
    };
    Ok(match action {
        "click" => {
            let button = match args.get("button").and_then(Value::as_str) {
                None | Some("left") => Button::Left,
                Some("right") => Button::Right,
                Some("middle") => Button::Middle,
                Some(other) => return Err(format!("`{other}` is not a button")),
            };
            click(button, 1)?
        }
        "double_click" => click(Button::Left, 2)?,
        "right_click" => click(Button::Right, 1)?,
        "move" => Act::Move {
            x: number("x")?,
            y: number("y")?,
        },
        "scroll" => Act::Scroll {
            x: number("x")?,
            y: number("y")?,
            lines: number("amount")?,
            across: 0,
        },
        "type" => Act::Type {
            text: text("text")?,
        },
        "press" => Act::Keys {
            chord: vec![text("key")?],
        },
        "hotkey" => Act::Keys {
            chord: args
                .get("keys")
                .and_then(Value::as_array)
                .and_then(|keys| {
                    keys.iter()
                        .map(|k| k.as_str().map(str::to_string))
                        .collect()
                })
                .ok_or("`keys` is a list of key names")?,
        },
        "focus_window" => {
            let windows = native.windows().map_err(|e| e.to_string())?;
            let id = args.get("id").and_then(Value::as_u64);
            let title = args.get("title").and_then(Value::as_str);
            let found = windows.iter().find(|w| match (id, title) {
                (Some(id), _) => w.id == id,
                (None, Some(title)) => w.title == title || w.app == title,
                (None, None) => false,
            });
            Act::Focus {
                window: found.ok_or("there is no such window")?.id,
            }
        }
        _ => return Err(format!("the seat does not do `{action}`")),
    })
}
