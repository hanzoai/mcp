//! The reference's simulated computer behind `Native`. `reference.swift`, built
//! beside its task bench, links its simulator and checker and answers one JSON
//! object a line; this is the other end. The simulator, its tasks, its checker
//! and its limits are used as they are.
//!
//! What the pilot reads is what the reference's session reads: the tree of the
//! application in front, the focused field, the commands in its menus, the
//! picture of the window, and the words in that picture, read by the same
//! system text recognition our macOS desktop uses. Roles are translated as our
//! macOS desktop translates them. Two things of theirs have no place in our
//! element and are not carried: whether a list is scrolled above or below what
//! shows, and a field's subrole. Their tree gives no field values.
//!
//! Our acts, on their computer:
//!
//! | ours | theirs |
//! |---|---|
//! | Press a control | click at its centre |
//! | Press a menu command | choose it |
//! | Click, left | click; a double click is two |
//! | Click, right or middle | none: refused |
//! | Move | pointer move |
//! | Drag | button down, drag, up |
//! | Scroll up or down | scroll at the point; sideways: none, refused |
//! | Type | post the text |
//! | Keys, Hold | one key press of the chord |
//! | Release | nothing, the press is already over |
//! | Set a field | click it, then type; theirs adds to what is there |
//! | Reach a field | click it; anything else: refused |
//! | Focus a window, Open a name | open that application |
//! | Open an address | open the URL |
//! | Shape, Place, Close | none: refused |
//!
//! Each act sent counts against their limit of actions for one request; a move
//! and a release do not, and a text typed is one act however it is sent.

#![allow(dead_code)]

use crate::vision;
use anyhow::{anyhow, bail, Context, Result};
use hanzo_autopilot::{Act, Element, Native, Rect, Role, Tree, Window};
use hanzo_computer::{Button, Screen, Shot, Word};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

pub const WIDTH: i32 = 1440;
pub const HEIGHT: i32 = 900;

/// The running server, one request and one answer at a time.
pub struct Pipe {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
}

impl Pipe {
    /// `log` takes what the server writes to its error stream.
    pub fn start(program: &str, log: &Path) -> Result<Shared> {
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(log)?)
            .spawn()
            .with_context(|| format!("{program} did not start"))?;
        let to = child.stdin.take().context("no input to the server")?;
        let from = BufReader::new(child.stdout.take().context("no output from the server")?);
        Ok(Arc::new(Mutex::new(Pipe { child, to, from })))
    }

    fn ask(&mut self, request: &Value) -> Result<Value> {
        writeln!(self.to, "{request}")?;
        self.to.flush()?;
        let mut line = String::new();
        loop {
            line.clear();
            if self.from.read_line(&mut line)? == 0 {
                bail!("the server ended");
            }
            // Their libraries may print notes of their own.
            if line.starts_with('{') {
                break;
            }
        }
        let answer: Value = serde_json::from_str(&line)?;
        if let Some(error) = answer["error"].as_str() {
            bail!("{error}");
        }
        Ok(answer)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub type Shared = Arc<Mutex<Pipe>>;

pub fn ask(pipe: &Shared, request: Value) -> Result<Value> {
    pipe.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .ask(&request)
}

/// Their roles as our macOS desktop names them.
fn role(ax: &str) -> Role {
    match ax {
        "AXButton" | "AXMenuButton" | "AXPopUpButton" => Role::Button,
        "AXLink" => Role::Link,
        "AXTextField" | "AXTextArea" | "AXComboBox" => Role::Field,
        "AXCheckBox" | "AXSwitch" => Role::Check,
        "AXRadioButton" => Role::Radio,
        "AXMenu" | "AXMenuBar" => Role::Menu,
        "AXMenuItem" | "AXMenuBarItem" | "AXRow" | "AXCell" => Role::Item,
        "AXSlider" => Role::Slider,
        "AXImage" => Role::Image,
        "AXStaticText" | "AXHeading" => Role::Text,
        _ => Role::Other,
    }
}

fn id(key: &str) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

fn number(value: &Value, key: &str) -> i32 {
    value[key].as_f64().unwrap_or(0.0).round() as i32
}

fn rect(value: &Value) -> Rect {
    Rect {
        x: number(value, "x"),
        y: number(value, "y"),
        w: number(value, "w"),
        h: number(value, "h"),
    }
}

/// What a control was, when it was last read.
enum Known {
    Control(Rect, Role),
    Command(Value, String),
}

/// The desktop of one task.
pub struct Machine {
    pipe: Shared,
    known: BTreeMap<u64, Known>,
    /// Actions left of their limit for one request.
    left: usize,
    /// The last act was typing: the pilot sends a text a character at a time,
    /// theirs posts it whole, and it is one action for both.
    typing: bool,
    /// Changes of the screen already reported by `wait`.
    seen: u64,
    picture: PathBuf,
}

impl Machine {
    pub fn new(pipe: Shared, limit: usize, scratch: &Path) -> Machine {
        Machine {
            pipe,
            known: BTreeMap::new(),
            left: limit,
            typing: false,
            seen: 0,
            picture: scratch.join("screen.png"),
        }
    }

    fn apps(&self) -> Result<Vec<(u64, String, bool)>> {
        let answer = ask(&self.pipe, json!({"cmd": "windows"}))?;
        answer["apps"]
            .as_array()
            .context("no applications")?
            .iter()
            .map(|a| {
                Ok((
                    a["pid"].as_u64().context("no pid")?,
                    a["name"].as_str().context("no name")?.to_string(),
                    a["front"].as_bool() == Some(true),
                ))
            })
            .collect()
    }

    fn open(&mut self, name: &str) -> Result<()> {
        self.send(json!({"kind": "open", "name": name}))
    }

    /// One act of theirs, counted against their limit.
    fn send(&mut self, mut act: Value) -> Result<()> {
        let typing = act["kind"] == "text";
        if !(typing && self.typing) {
            if self.left == 0 {
                bail!("the limit of actions for one request is reached");
            }
            self.left -= 1;
        }
        self.typing = typing;
        act["cmd"] = json!("act");
        ask(&self.pipe, act).map(|_| ())
    }

    fn click(&mut self, x: i32, y: i32) -> Result<()> {
        self.send(json!({"kind": "click", "x": x, "y": y}))
    }

    fn control(&self, element: u64) -> Result<(Rect, Role)> {
        match self.known.get(&element) {
            Some(Known::Control(rect, role)) => Ok((*rect, *role)),
            _ => bail!("that control is gone"),
        }
    }

    fn keys(&mut self, chord: &[String]) -> Result<()> {
        let mut modifiers = Vec::new();
        let mut key = String::new();
        for part in chord {
            let part = part.to_ascii_lowercase();
            match part.as_str() {
                "cmd" | "command" | "meta" | "super" | "win" => modifiers.push("command"),
                "ctrl" | "control" => modifiers.push("control"),
                "alt" | "option" | "opt" => modifiers.push("option"),
                "shift" => modifiers.push("shift"),
                "enter" => key = "return".into(),
                "esc" => key = "escape".into(),
                "backspace" => key = "delete".into(),
                _ => key = part,
            }
        }
        self.send(json!({"kind": "key", "modifiers": modifiers, "key": key}))
    }
}

impl Native for Machine {
    fn windows(&mut self) -> Result<Vec<Window>> {
        let mut all: Vec<Window> = self
            .apps()?
            .into_iter()
            .map(|(pid, name, front)| Window {
                id: pid,
                pid: pid as u32,
                app: name.clone(),
                title: name,
                rect: Rect {
                    x: 0,
                    y: 0,
                    w: WIDTH,
                    h: HEIGHT,
                },
                focused: front,
            })
            .collect();
        all.sort_by_key(|w| !w.focused);
        Ok(all)
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        let window = self
            .windows()?
            .into_iter()
            .find(|w| window.map_or(w.focused, |id| w.id == id))
            .context("there is no such window")?;
        let answer = ask(&self.pipe, json!({"cmd": "tree", "pid": window.pid}))?;
        let mut elements = Vec::new();
        for e in answer["elements"].as_array().context("no tree")? {
            let id = id(e["key"].as_str().context("no key")?);
            let role = role(e["role"].as_str().unwrap_or_default());
            let rect = rect(e);
            self.known.insert(id, Known::Control(rect, role));
            elements.push(Element {
                id,
                role,
                name: e["label"].as_str().unwrap_or_default().to_string(),
                value: None,
                rect,
                window: window.id,
                pid: window.pid,
                enabled: e["enabled"].as_bool() != Some(false),
                focused: e["focused"].as_bool() == Some(true),
                showing: true,
                secret: false,
                on: e["on"].as_bool(),
                within: Vec::new(),
            });
        }
        Ok(Tree { window, elements })
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }

    fn text(&mut self, _element: u64, _tail: usize) -> Result<String> {
        bail!("no terminal here")
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        match act {
            Act::Press { element } => match self.known.get(element) {
                Some(Known::Command(menu, label)) => {
                    let choose = json!({"kind": "choose", "menu": menu, "label": label});
                    self.send(choose)
                }
                _ => {
                    let (x, y) = self.control(*element)?.0.center();
                    self.click(x, y)
                }
            },
            Act::Click {
                x,
                y,
                button: Button::Left,
                count,
            } => (0..(*count).max(1)).try_for_each(|_| self.click(*x, *y)),
            Act::Move { x, y } => ask(
                &self.pipe,
                json!({"cmd": "act", "kind": "move", "x": x, "y": y}),
            )
            .map(|_| ()),
            Act::Drag {
                from,
                to,
                button: Button::Left,
            } => self.send(
                json!({"kind": "drag", "x": from.0, "y": from.1, "to_x": to.0, "to_y": to.1}),
            ),
            Act::Scroll { x, y, lines, .. } if *lines != 0 => {
                let direction = if *lines > 0 { "up" } else { "down" };
                self.send(json!({"kind": "scroll", "direction": direction, "amount": lines.abs(), "x": x, "y": y}))
            }
            Act::Type { text } => self.send(json!({"kind": "text", "text": text})),
            Act::Keys { chord } | Act::Hold { chord } => self.keys(chord),
            Act::Release { .. } => Ok(()),
            Act::Set { element, value } => {
                let (x, y) = self.control(*element)?.0.center();
                self.click(x, y)?;
                self.send(json!({"kind": "text", "text": value}))
            }
            Act::Reach { element } => match self.control(*element)? {
                (rect, Role::Field) => {
                    let (x, y) = rect.center();
                    self.click(x, y)
                }
                _ => bail!("only a field can be given the keyboard here"),
            },
            Act::Focus { window } => {
                let name = self
                    .apps()?
                    .into_iter()
                    .find(|a| a.0 == *window)
                    .map(|a| a.1)
                    .context("there is no such window")?;
                self.open(&name)
            }
            Act::Open { target } if target.contains("://") || target.starts_with("www.") => {
                self.send(json!({"kind": "url", "url": target}))
            }
            Act::Open { target } => self.open(target),
            _ => Err(anyhow!("this computer has no such act")),
        }
    }

    fn menu(&mut self, _window: Option<u64>) -> Result<Vec<Element>> {
        let front = self
            .windows()?
            .into_iter()
            .find(|w| w.focused)
            .context("no window is open")?;
        let answer = ask(&self.pipe, json!({"cmd": "menu"}))?;
        let mut out = Vec::new();
        for command in answer["commands"].as_array().context("no menus")? {
            let label = command["label"].as_str().unwrap_or_default().to_string();
            let menu = command["menu"].clone();
            let within: Vec<String> = serde_json::from_value(menu.clone()).unwrap_or_default();
            let id = id(&format!("menu/{}/{menu}/{label}", front.pid));
            self.known.insert(id, Known::Command(menu, label.clone()));
            out.push(Element {
                id,
                role: Role::Item,
                name: label,
                value: None,
                rect: Rect::default(),
                window: front.id,
                pid: front.pid,
                enabled: true,
                focused: false,
                showing: false,
                secret: false,
                on: None,
                within,
            });
        }
        Ok(out)
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        ask(&self.pipe, json!({"cmd": "shot", "path": self.picture}))?;
        let whole = vision::png(&self.picture)?;
        let Some(r) = rect else { return Ok(whole) };
        let (left, top) = (r.x.clamp(0, WIDTH - 1), r.y.clamp(0, HEIGHT - 1));
        let w = r.w.clamp(1, WIDTH - left) as usize;
        let h = r.h.clamp(1, HEIGHT - top) as usize;
        let mut rgba = Vec::with_capacity(w * h * 4);
        for row in top as usize..top as usize + h {
            let start = (row * whole.w as usize + left as usize) * 4;
            rgba.extend_from_slice(&whole.rgba[start..start + w * 4]);
        }
        Ok(Shot {
            w: w as u32,
            h: h as u32,
            rgba,
        })
    }

    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        let r = rect.unwrap_or(Rect {
            x: 0,
            y: 0,
            w: WIDTH,
            h: HEIGHT,
        });
        let answer = ask(
            &self.pipe,
            json!({"cmd": "read", "x": r.x, "y": r.y, "w": r.w, "h": r.h}),
        )?;
        Ok(answer["words"]
            .as_array()
            .context("no words")?
            .iter()
            .map(|w| Word {
                text: w["text"].as_str().unwrap_or_default().to_string(),
                rect: self::rect(w),
            })
            .collect())
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok((WIDTH, HEIGHT))
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        Ok(vec![Screen {
            name: "main".into(),
            rect: Rect {
                x: 0,
                y: 0,
                w: WIDTH,
                h: HEIGHT,
            },
            scale: 100,
        }])
    }

    fn over(&mut self, _x: i32, _y: i32) -> Result<Option<u64>> {
        Ok(self.windows()?.first().map(|w| w.id))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        Ok((0, 0))
    }

    fn idle(&mut self) -> Result<Duration> {
        Ok(Duration::from_secs(3600))
    }

    fn wait(&mut self, within: Duration) -> Result<bool> {
        let now = ask(&self.pipe, json!({"cmd": "windows"}))?["changes"]
            .as_u64()
            .unwrap_or(0);
        if now != self.seen {
            self.seen = now;
            return Ok(true);
        }
        std::thread::sleep(within.min(Duration::from_millis(60)));
        Ok(false)
    }
}
