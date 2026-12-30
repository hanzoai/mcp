//! Everyday requests from end to end on the private desktop: a calculator and
//! an editor on `:87`, brought up by the stage. Each must finish, and every
//! call it made to the platform is printed with when it began and how long it
//! took.
//!
//! It sends real input, so it runs when asked for and on that display only.

#![cfg(target_os = "linux")]

use anyhow::{anyhow, Result};
use hanzo_autopilot::ask::{Ask, Question, Reply};
use hanzo_autopilot::brain::{Brain, Config};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::{Parts, Pilot};
use hanzo_autopilot::seat;
use hanzo_autopilot::terminals::Watch;
use hanzo_autopilot::{apps, Act, Element, Event, Mode, Native, Rect, Tree, Window};
use hanzo_computer::canvas::Canvas;
use hanzo_computer::{native, Screen, Shot, Word};
use hanzo_fleet::View;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zapd::frame::{self, Descriptor, Frame};

type Calls = Arc<Mutex<Vec<(&'static str, Instant, Duration)>>>;

/// The platform, with every call recorded.
struct Timed(Box<dyn Native>, Calls);

macro_rules! timed {
    ($self:ident, $name:literal, $call:expr) => {{
        let start = Instant::now();
        let out = $call;
        $self
            .1
            .lock()
            .unwrap()
            .push(($name, start, start.elapsed()));
        out
    }};
}

impl Native for Timed {
    fn windows(&mut self) -> Result<Vec<Window>> {
        timed!(self, "windows", self.0.windows())
    }
    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        timed!(self, "look", self.0.look(window))
    }
    fn terminals(&mut self) -> Result<Vec<Element>> {
        timed!(self, "terminals", self.0.terminals())
    }
    fn text(&mut self, element: u64, tail: usize) -> Result<String> {
        timed!(self, "text", self.0.text(element, tail))
    }
    fn act(&mut self, act: &Act) -> Result<()> {
        timed!(self, "act", self.0.act(act))
    }
    fn menu(&mut self, window: Option<u64>) -> Result<Vec<Element>> {
        timed!(self, "menu", self.0.menu(window))
    }
    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        timed!(self, "shot", self.0.shot(rect))
    }
    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        timed!(self, "read", self.0.read(rect))
    }
    fn screen(&mut self) -> Result<(i32, i32)> {
        timed!(self, "screen", self.0.screen())
    }
    fn screens(&mut self) -> Result<Vec<Screen>> {
        timed!(self, "screens", self.0.screens())
    }
    fn over(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        timed!(self, "over", self.0.over(x, y))
    }
    fn pointer(&mut self) -> Result<(i32, i32)> {
        timed!(self, "pointer", self.0.pointer())
    }
    fn idle(&mut self) -> Result<Duration> {
        timed!(self, "idle", self.0.idle())
    }
    fn wait(&mut self, within: Duration) -> Result<bool> {
        timed!(self, "wait", self.0.wait(within))
    }
}

fn focus(eye: &mut dyn Native, app: &str, title: &str) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let window = eye.windows()?.into_iter().find(|w| {
            w.app.to_lowercase().contains(app) && w.title.contains(title) && w.rect.w > 100
        });
        if let Some(window) = window {
            eye.act(&Act::Focus { window: window.id })?;
            std::thread::sleep(Duration::from_millis(400));
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(anyhow!("no {app} window titled {title:?} on the stage"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Asks, and gives what the step that ran was reported as.
fn finish(pilot: &Pilot, events: &Receiver<Event>, calls: &Calls, request: &str) -> String {
    while events.try_recv().is_ok() {}
    calls.lock().unwrap().clear();
    let start = Instant::now();
    pilot.ask(request);
    let (ok, detail) = loop {
        let event = events
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("{request}: nothing more was said"));
        match event {
            Event::Ran { ok, detail, .. } => break (ok, detail),
            Event::Reply { text, .. } => break (false, text),
            Event::Proposed { verdict, .. } => {
                assert_eq!(format!("{verdict:?}"), "Run", "{request}");
            }
            _ => {}
        }
    };
    let confirmed = Instant::now();
    // Long enough for anything that goes on reading to be seen doing it.
    std::thread::sleep(Duration::from_millis(1500));
    let calls = calls.lock().unwrap();
    let sent = calls
        .iter()
        .find(|(name, ..)| *name == "act")
        .map(|(_, at, took)| (*at + *took).saturating_duration_since(start));
    let after = calls
        .iter()
        .filter(|(name, at, _)| *at > confirmed && !matches!(*name, "wait" | "idle"))
        .map(|(name, ..)| *name)
        .collect::<Vec<_>>();
    println!(
        "{request}: {detail}; act sent {sent:.1?}, confirmed {:.1?}, read after {after:?}, load {}",
        confirmed - start,
        std::fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .split(' ')
            .next()
            .unwrap_or("?")
    );
    for (name, at, took) in calls.iter() {
        println!(
            "  {:>9.1?} {name:<9} {took:.1?}",
            at.saturating_duration_since(start)
        );
    }
    assert!(
        ok || detail.starts_with("nothing moved"),
        "{request}: {detail}"
    );
    detail
}

struct Editor(std::process::Child);

impl Drop for Editor {
    fn drop(&mut self) {
        // Started here, so ended here.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "sends input to the private desktop :87"]
fn everyday_requests_finish() {
    assert_eq!(
        std::env::var("DISPLAY").as_deref(),
        Ok(":87"),
        "this runs on the private desktop only"
    );
    let dir = tempfile::tempdir().unwrap();
    let long = dir.path().join("long.txt");
    let lines: String = (1..=400).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&long, lines).unwrap();
    let _editor = Editor(
        std::process::Command::new("gedit")
            .args(["--standalone".as_ref(), long.as_os_str()])
            .spawn()
            .expect("gedit"),
    );

    let mut eye = native().expect("the desktop");
    let calls = Calls::default();
    let theirs = calls.clone();
    let store = dir.path().join("memory.db");
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: Box::new(Timed(native()?, theirs)),
            watch: Box::new(Watch::new()),
            store: Store::open(&store, 1)?,
            // All of these are built-in commands: no model is asked.
            brain: Brain::new(Config {
                local: "http://127.0.0.1:1".into(),
                ..Config::default()
            })?,
            apps: apps::installed(),
        })
    })
    .expect("start");
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);
    let chord = |eye: &mut dyn Native, keys: &[&str]| {
        eye.act(&Act::Keys {
            chord: keys.iter().map(|k| k.to_string()).collect(),
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
    };

    // The editor's window takes the front when it appears, so it comes first.
    focus(eye.as_mut(), "gedit", "long.txt").unwrap();
    focus(eye.as_mut(), "calculator", "").unwrap();
    chord(eye.as_mut(), &["escape"]);
    finish(&pilot, &events, &calls, "press 7");

    focus(eye.as_mut(), "gedit", "long.txt").unwrap();
    chord(eye.as_mut(), &["ctrl", "home"]);
    let tree = eye.look(None).unwrap();
    println!("in front: {:?}", tree.window);
    for e in &tree.elements {
        if e.showing && e.rect.w > 300 && e.rect.h > 200 {
            let read = eye.text(e.id, 80);
            println!(
                "  large: {:?} {:?} focused {} {read:?}",
                e.role, e.name, e.focused
            );
        }
    }
    finish(&pilot, &events, &calls, "type hello");
    // The same again, with the title already marked as changed.
    finish(&pilot, &events, &calls, "type hello");
    chord(eye.as_mut(), &["ctrl", "z"]);
    chord(eye.as_mut(), &["ctrl", "z"]);

    chord(eye.as_mut(), &["ctrl", "home"]);
    let down = finish(&pilot, &events, &calls, "scroll down");
    assert_eq!(down, "the page moved");
    chord(eye.as_mut(), &["ctrl", "end"]);
    let end = finish(&pilot, &events, &calls, "scroll down");
    assert_eq!(end, "nothing moved: already at the end");
    pilot.stop();
}

struct Unasked;

impl Ask for Unasked {
    fn ask(&self, _: Question, _: Reply) -> Result<(), String> {
        Err("nobody is at this desktop".into())
    }
}

/// A shot packed as the seat packs it.
fn jpeg(shot: &Shot) -> Vec<u8> {
    let whole = Rect {
        x: 0,
        y: 0,
        w: shot.w as i32,
        h: shot.h as i32,
    };
    let mut canvas = Canvas::new(shot.w, shot.h, 1);
    canvas.paint(whole, shot);
    canvas.pack(whole, 1600).unwrap().1
}

/// The next view pushed, taken as seen; its pictures' length.
fn view(stream: &mut UnixStream, to: &str) -> (View, usize) {
    loop {
        let frame = read(stream);
        if let Some((view, pictures)) = View::read(&frame.payload) {
            send(stream, to, "seen", json!({}));
            return (view, pictures.len());
        }
    }
}

fn read(stream: &mut UnixStream) -> Frame {
    let mut head = [0; 4];
    stream.read_exact(&mut head).expect("frame");
    let mut body = vec![0; u32::from_le_bytes(head) as usize];
    stream.read_exact(&mut body).expect("frame");
    Frame::decode(&[head.to_vec(), body].concat()).expect("a frame")
}

fn send(stream: &mut UnixStream, to: &str, action: &str, args: Value) {
    let payload = seat::encode(action, &[("args".into(), args.to_string())]);
    let route = Frame::new(frame::ROUTE, "cli/watcher", to, payload);
    stream.write_all(&route.encode()).expect("send");
}

/// A circuit of its own on the router, as a watcher holds one.
fn line() -> UnixStream {
    let mut stream = UnixStream::connect(zapd::socket_path()).expect("router");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let hello = Descriptor {
        role: frame::ROLE_CONSUMER,
        brand: "hanzo".into(),
        caps: Vec::new(),
        attrs: Vec::new(),
    };
    let hello = Frame::new(frame::HELLO, "cli/watcher", "", frame::encode_hello(&hello));
    stream.write_all(&hello.encode()).expect("hello");
    stream
}

fn spread(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!(
        "{what}: median {:.1?}, p95 {:.1?}, n {}, load {}",
        times[times.len() / 2],
        times[times.len() * 95 / 100],
        times.len(),
        load.split(' ').next().unwrap_or("?")
    );
}

#[test]
#[ignore = "sends input to the private desktop :87"]
fn a_watcher_sees_and_drives() {
    assert_eq!(
        std::env::var("DISPLAY").as_deref(),
        Ok(":87"),
        "this runs on the private desktop only"
    );
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("watched.txt");
    std::fs::write(&note, "").unwrap();
    let _editor = Editor(
        std::process::Command::new("gedit")
            .args(["--standalone".as_ref(), note.as_os_str()])
            .spawn()
            .expect("gedit"),
    );
    let store = dir.path().join("memory.db");
    let seat = seat::hold(
        move || {
            Ok(Parts {
                native: native()?,
                watch: Box::new(Watch::new()),
                store: Store::open(&store, 1)?,
                brain: Brain::new(Config::default())?,
                apps: Vec::new(),
            })
        },
        Box::new(Unasked),
    )
    .expect("the seat");
    let mut eye = native().expect("the desktop");
    focus(eye.as_mut(), "gedit", "watched.txt").unwrap();
    let node = zapd::Node::join("cli/watcher", zapd::frame::ROLE_CONSUMER, "hanzo", &[]);
    let end = Instant::now() + Duration::from_secs(20);
    let to = loop {
        if let Some(to) = zapd::block_on(seat::find(&node)).ok().flatten() {
            break to;
        }
        assert!(Instant::now() < end, "no seat on the router");
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut stream = line();
    send(&mut stream, &to, "watch", json!({}));
    let (mut framed, mut bytes) = (Vec::new(), 0);
    while !matches!(view(&mut stream, &to).0, View::Frame { .. }) {}
    for i in 0..30 {
        // Past the rate limit, with whatever the last act changed seen.
        stream
            .set_read_timeout(Some(Duration::from_millis(400)))
            .unwrap();
        let mut head = [0; 4];
        while stream.read_exact(&mut head).is_ok() {
            let mut body = vec![0; u32::from_le_bytes(head) as usize];
            stream.read_exact(&mut body).expect("frame");
            send(&mut stream, &to, "seen", json!({}));
        }
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let start = Instant::now();
        let text = if i % 10 == 9 { "\n" } else { "word " };
        send(&mut stream, &to, "type", json!({ "text": text }));
        loop {
            // The act's answer and how things stand come between.
            let frame = read(&mut stream);
            if let Some((shown, pictures)) = View::read(&frame.payload) {
                send(&mut stream, &to, "seen", json!({}));
                if matches!(shown, View::Frame { .. }) {
                    framed.push(start.elapsed());
                    bytes = bytes.max(pictures.len());
                    break;
                }
            }
        }
    }
    println!("largest {bytes} bytes");
    spread("input sent to the frame that shows it", framed);
    drop(seat);
}

/// The middle and the nineteenth of twenty, in milliseconds.
fn of(mut times: Vec<f64>) -> String {
    times.sort_by(f64::total_cmp);
    format!(
        "median {:.0} p95 {:.0}",
        times[times.len() / 2],
        times[times.len() * 95 / 100]
    )
}

/// Thirty presses of one button: when the act was sent, when the window showed
/// it, when the step was reported and when the request stopped reading, and
/// where the time between sending and reporting went.
#[test]
#[ignore = "sends input to the private desktop :87"]
fn a_press_is_timed() {
    assert_eq!(
        std::env::var("DISPLAY").as_deref(),
        Ok(":87"),
        "this runs on the private desktop only"
    );
    let dir = tempfile::tempdir().unwrap();
    let mut eye = native().expect("the desktop");
    let calls = Calls::default();
    let theirs = calls.clone();
    let store = dir.path().join("memory.db");
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: Box::new(Timed(native()?, theirs)),
            watch: Box::new(Watch::new()),
            store: Store::open(&store, 1)?,
            brain: Brain::new(Config {
                local: "http://127.0.0.1:1".into(),
                ..Config::default()
            })?,
            apps: apps::installed(),
        })
    })
    .expect("start");
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);
    focus(eye.as_mut(), "calculator", "").unwrap();
    let window = eye
        .windows()
        .unwrap()
        .into_iter()
        .find(|w| w.focused)
        .expect("the calculator in front");

    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut columns: [Vec<f64>; 8] = Default::default();
    for _ in 0..30 {
        eye.act(&Act::Keys {
            chord: vec!["escape".into()],
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(700));
        while events.try_recv().is_ok() {}
        let before = eye.shot(Some(window.rect)).unwrap();
        calls.lock().unwrap().clear();
        let (start, confirmed, shown) = std::thread::scope(|scope| {
            let eye = &mut eye;
            let start = Instant::now();
            let watcher = scope.spawn(move || loop {
                let now = eye.shot(Some(window.rect)).unwrap();
                if now.rgba != before.rgba {
                    return Instant::now();
                }
                assert!(start.elapsed() < Duration::from_secs(10), "nothing shown");
                std::thread::sleep(Duration::from_millis(1));
            });
            pilot.ask("press 7");
            loop {
                match events.recv_timeout(Duration::from_secs(30)).expect("Ran") {
                    Event::Ran { ok, detail, .. } => {
                        assert!(ok, "{detail}");
                        break;
                    }
                    Event::Reply { text, .. } => panic!("{text}"),
                    _ => {}
                }
            }
            let confirmed = Instant::now();
            (start, confirmed, watcher.join().unwrap())
        });
        std::thread::sleep(Duration::from_millis(900));
        let calls = calls.lock().unwrap();
        let (_, at, took) = calls
            .iter()
            .find(|(name, ..)| *name == "act")
            .expect("an act");
        let sent = *at + *took;
        let finished = calls
            .iter()
            .filter(|(name, ..)| matches!(*name, "look" | "screen"))
            .map(|(_, at, took)| *at + *took)
            .fold(confirmed, Instant::max);
        let between = |names: &[&str]| -> f64 {
            calls
                .iter()
                .filter(|(name, at, _)| *at >= sent && *at < confirmed && names.contains(name))
                .map(|(.., took)| ms(*took))
                .sum()
        };
        let looks = calls
            .iter()
            .filter(|(name, at, _)| *name == "look" && *at >= sent && *at < confirmed)
            .count();
        if columns[0].is_empty() {
            println!(
                "one press: sent {:.1?}, shown {:.1?}",
                sent - start,
                shown.duration_since(start)
            );
            for (name, at, took) in calls.iter() {
                println!(
                    "  {:>9.1?} {name:<9} {took:.1?}",
                    at.saturating_duration_since(start)
                );
            }
            let tree = eye.look(None).unwrap();
            let shown: Vec<_> = tree
                .elements
                .iter()
                .filter(|e| {
                    e.value.is_some() || e.focused || format!("{:?}", e.role).contains("Text")
                })
                .collect();
            println!("  {shown:?}");
        }
        let row = [
            ms(sent - start),
            ms(shown.saturating_duration_since(start)),
            ms(confirmed - start),
            ms(finished - start),
            ms(shown.saturating_duration_since(sent)),
            between(&["wait"]),
            between(&["look", "windows", "text", "screen"]),
            looks as f64,
        ];
        for (column, value) in columns.iter_mut().zip(row) {
            column.push(value);
        }
    }
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!("press 7, n 30, ms, load {}", load.trim());
    let names = [
        "request to sent",
        "request to window changed",
        "request to confirmed",
        "request to finished",
        "  sent to window changed (the app)",
        "  sent to confirmed: waiting",
        "  sent to confirmed: reading",
        "  sent to confirmed: walks",
    ];
    for (name, column) in names.into_iter().zip(columns) {
        println!("{name:<34} {}", of(column));
    }
    pilot.stop();
}

/// A list shown by a dialog, taken to its end, does not move.
#[test]
#[ignore = "sends input to the private desktop :87"]
fn a_list_at_its_end_does_not_move() {
    assert_eq!(
        std::env::var("DISPLAY").as_deref(),
        Ok(":87"),
        "this runs on the private desktop only"
    );
    let dir = tempfile::tempdir().unwrap();
    let rows: Vec<String> = (1..=300).map(|n| n.to_string()).collect();
    let _list = Editor(
        std::process::Command::new("zenity")
            .args([
                "--list",
                "--title=Rows",
                "--column=Row",
                "--width=400",
                "--height=500",
            ])
            .args(&rows)
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("zenity"),
    );
    let mut eye = native().expect("the desktop");
    let calls = Calls::default();
    let theirs = calls.clone();
    let store = dir.path().join("memory.db");
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: Box::new(Timed(native()?, theirs)),
            watch: Box::new(Watch::new()),
            store: Store::open(&store, 1)?,
            brain: Brain::new(Config {
                local: "http://127.0.0.1:1".into(),
                ..Config::default()
            })?,
            apps: apps::installed(),
        })
    })
    .expect("start");
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);
    focus(eye.as_mut(), "zenity", "Rows").unwrap();
    let down = finish(&pilot, &events, &calls, "scroll down");
    assert_eq!(down, "the page moved");
    for _ in 0..40 {
        eye.act(&Act::Keys {
            chord: vec!["pagedown".into()],
        })
        .unwrap();
    }
    std::thread::sleep(Duration::from_millis(800));
    let keep = |eye: &mut dyn Native, name: &str| {
        let Some(to) = std::env::var_os("HOME") else {
            return;
        };
        let window = eye.windows().unwrap().into_iter().find(|w| w.focused);
        let shot = eye.shot(window.map(|w| w.rect)).unwrap();
        std::fs::write(std::path::Path::new(&to).join(name), jpeg(&shot)).unwrap();
    };
    keep(eye.as_mut(), "end-before.jpg");
    let end = finish(&pilot, &events, &calls, "scroll down");
    keep(eye.as_mut(), "end-after.jpg");
    assert_eq!(end, "nothing moved: already at the end");
    pilot.stop();
}

/// How many of thirty runs of a request that changes nothing were called done.
fn falsely(pilot: &Pilot, events: &Receiver<Event>, request: &str) -> usize {
    (0..30)
        .filter(|_| {
            while events.try_recv().is_ok() {}
            pilot.ask(request);
            loop {
                match events
                    .recv_timeout(Duration::from_secs(30))
                    .expect("an end")
                {
                    Event::Ran { ok, .. } => break ok,
                    Event::Reply { .. } => break false,
                    _ => {}
                }
            }
        })
        .count()
}

/// What changes nothing is not done, beside a bar that never stops moving or a
/// blinking caret.
#[test]
#[ignore = "sends input to the private desktop :87"]
fn nothing_is_done_beside_what_moves() {
    assert_eq!(
        std::env::var("DISPLAY").as_deref(),
        Ok(":87"),
        "this runs on the private desktop only"
    );
    let dir = tempfile::tempdir().unwrap();
    let _busy = Editor(
        std::process::Command::new("zenity")
            .args(["--progress", "--pulsate", "--title=Busy", "--text=Working"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("zenity"),
    );
    let mut eye = native().expect("the desktop");
    let store = dir.path().join("memory.db");
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: native()?,
            watch: Box::new(Watch::new()),
            store: Store::open(&store, 1)?,
            brain: Brain::new(Config {
                local: "http://127.0.0.1:1".into(),
                ..Config::default()
            })?,
            apps: apps::installed(),
        })
    })
    .expect("start");
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);
    focus(eye.as_mut(), "zenity", "Busy").unwrap();
    let typed = falsely(&pilot, &events, "type zzz");
    println!("typing that does nothing, called done: {typed} of 30");
    focus(eye.as_mut(), "calculator", "").unwrap();
    eye.act(&Act::Keys {
        chord: vec!["escape".into()],
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let pressed = falsely(&pilot, &events, "press =");
    println!("= on an empty calculator beside its caret, called done: {pressed} of 30");
    assert_eq!((typed, pressed), (0, 0));
    pilot.stop();
}

/// Ten runs of a request with several acts, from asking to its last report.
#[test]
#[ignore = "sends input to the private desktop :87"]
fn a_sum_is_timed() {
    assert_eq!(
        std::env::var("DISPLAY").as_deref(),
        Ok(":87"),
        "this runs on the private desktop only"
    );
    let dir = tempfile::tempdir().unwrap();
    let mut eye = native().expect("the desktop");
    let calls = Calls::default();
    let theirs = calls.clone();
    let store = dir.path().join("memory.db");
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: Box::new(Timed(native()?, theirs)),
            watch: Box::new(Watch::new()),
            store: Store::open(&store, 1)?,
            brain: Brain::new(Config {
                local: "http://127.0.0.1:1".into(),
                ..Config::default()
            })?,
            apps: apps::installed(),
        })
    })
    .expect("start");
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);
    let mut times = Vec::new();
    for run in 0..10 {
        focus(eye.as_mut(), "calculator", "").unwrap();
        eye.act(&Act::Keys {
            chord: vec!["escape".into()],
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(700));
        while events.try_recv().is_ok() {}
        calls.lock().unwrap().clear();
        let start = Instant::now();
        pilot.ask("open calculator and add 2 and 2");
        let mut last = None;
        let mut said = Vec::new();
        while let Ok(event) = events.recv_timeout(Duration::from_secs(3)) {
            match event {
                Event::Ran { ok, detail, .. } => {
                    last = Some(start.elapsed());
                    said.push(format!("{ok} {detail} at {:.0?}", start.elapsed()));
                }
                Event::Reply { text, .. } => said.push(text),
                _ => {}
            }
        }
        let tree = eye.look(None).unwrap();
        let shows = tree
            .elements
            .iter()
            .find(|e| e.focused)
            .and_then(|e| e.value.clone());
        if run == 0 {
            println!("said: {said:?}");
            for (name, at, took) in calls.lock().unwrap().iter() {
                if matches!(*name, "act" | "look") {
                    println!(
                        "  {:>9.1?} {name:<5} {took:.1?}",
                        at.saturating_duration_since(start)
                    );
                }
            }
        }
        assert_eq!(shows.as_deref(), Some("4"), "{said:?}");
        times.push(last.expect("a step ran").as_secs_f64() * 1000.0);
    }
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!(
        "open calculator and add 2 and 2, n {}, request to last report ms: {}, load {}",
        times.len(),
        of(times),
        load.trim()
    );
    pilot.stop();
}

/// Finding in a terminal presses its find button and types into the box.
#[test]
#[ignore = "sends input to the private desktop :87"]
fn a_word_is_found_in_a_terminal() {
    assert_eq!(
        std::env::var("DISPLAY").as_deref(),
        Ok(":87"),
        "this runs on the private desktop only"
    );
    let dir = tempfile::tempdir().unwrap();
    let mut eye = native().expect("the desktop");
    let store = dir.path().join("memory.db");
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: native()?,
            watch: Box::new(Watch::new()),
            store: Store::open(&store, 1)?,
            brain: Brain::new(Config {
                local: "http://127.0.0.1:1".into(),
                ..Config::default()
            })?,
            apps: apps::installed(),
        })
    })
    .expect("start");
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);
    focus(eye.as_mut(), "terminal", "").unwrap();
    pilot.ask("find zebra");
    let (ok, detail) = loop {
        match events
            .recv_timeout(Duration::from_secs(30))
            .expect("an end")
        {
            Event::Proposed { step, verdict, .. } => {
                println!("{step:?} {verdict:?}");
                if format!("{verdict:?}").starts_with("Hold") {
                    pilot.answer(step.id, true, false);
                }
            }
            Event::Ran { ok, detail, .. } => break (ok, detail),
            Event::Reply { text, .. } => break (false, text),
            _ => {}
        }
    };
    println!("find zebra: {ok} {detail}");
    eye.act(&Act::Keys {
        chord: vec!["escape".into()],
    })
    .unwrap();
    assert!(ok, "{detail}");
    pilot.stop();
}
