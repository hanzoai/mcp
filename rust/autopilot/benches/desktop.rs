//! Everyday acts on a real desktop: a request in words to the change it should
//! make, the platform's own delay included. Input goes only to a desktop of
//! its own, which it raises and ends.
//!
//!   cargo bench --bench desktop -- [--runs 5] [--only NAME]
//!
//! What counts as changed is read through accessibility or from the application
//! itself (its windows, its exit, what it prints), never from pixels. Each run
//! is one line in the `.jsonl` beside the results: when the request was given,
//! when the screen was read, the act decided, the input sent, the change seen
//! and done reported, all in milliseconds from the request.

#[path = "support/stage.rs"]
mod stage;
mod support;

use hanzo_autopilot::brain::{Brain, Config};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::{Parts, Pilot};
use hanzo_autopilot::terminals::Watch;
use hanzo_autopilot::{apps, Act, Element, Event, Mode, Native, Rect, Tree, Window};
use hanzo_computer::{native, Role, Screen, Shot, Word};
use serde_json::{json, Map, Value};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ROWS: usize = 300;

/// Every platform call the engine made during one run: what, when it began and
/// how long it took.
#[derive(Default)]
struct Marks {
    start: Option<Instant>,
    calls: Vec<(f64, f64, String)>,
    /// The shortest "person idle" the engine was told.
    idle: Option<f64>,
}

/// The engine's own desktop, with a clock on it.
struct Tap {
    desk: Box<dyn Native>,
    marks: Arc<Mutex<Marks>>,
}

impl Tap {
    fn timed<T>(
        &mut self,
        call: impl Fn() -> String,
        f: impl FnOnce(&mut Box<dyn Native>) -> T,
    ) -> T {
        let from = Instant::now();
        let out = f(&mut self.desk);
        let took = from.elapsed().as_secs_f64() * 1e3;
        if let Ok(mut m) = self.marks.lock() {
            if let Some(start) = m.start {
                let at = from.saturating_duration_since(start).as_secs_f64() * 1e3;
                m.calls.push((at, took, call()));
            }
        }
        out
    }
}

impl Native for Tap {
    fn windows(&mut self) -> anyhow::Result<Vec<Window>> {
        self.timed(|| "windows".into(), |d| d.windows())
    }
    fn look(&mut self, window: Option<u64>) -> anyhow::Result<Tree> {
        self.timed(|| "look".into(), |d| d.look(window))
    }
    fn terminals(&mut self) -> anyhow::Result<Vec<Element>> {
        self.timed(|| "terminals".into(), |d| d.terminals())
    }
    fn text(&mut self, element: u64, tail: usize) -> anyhow::Result<String> {
        self.timed(|| "text".into(), |d| d.text(element, tail))
    }
    fn act(&mut self, act: &Act) -> anyhow::Result<()> {
        self.timed(|| format!("act {act:?}"), |d| d.act(act))
    }
    fn menu(&mut self, window: Option<u64>) -> anyhow::Result<Vec<Element>> {
        self.timed(|| "menu".into(), |d| d.menu(window))
    }
    fn shot(&mut self, rect: Option<Rect>) -> anyhow::Result<Shot> {
        self.timed(|| "shot".into(), |d| d.shot(rect))
    }
    fn read(&mut self, rect: Option<Rect>) -> anyhow::Result<Vec<Word>> {
        self.timed(|| "read".into(), |d| d.read(rect))
    }
    fn screen(&mut self) -> anyhow::Result<(i32, i32)> {
        self.timed(|| "screen".into(), |d| d.screen())
    }
    fn screens(&mut self) -> anyhow::Result<Vec<Screen>> {
        self.timed(|| "screens".into(), |d| d.screens())
    }
    fn over(&mut self, x: i32, y: i32) -> anyhow::Result<Option<u64>> {
        self.timed(|| "over".into(), |d| d.over(x, y))
    }
    fn pointer(&mut self) -> anyhow::Result<(i32, i32)> {
        self.timed(|| "pointer".into(), |d| d.pointer())
    }
    fn idle(&mut self) -> anyhow::Result<Duration> {
        let out = self.timed(|| "idle".into(), |d| d.idle());
        if let (Ok(idle), Ok(mut m)) = (&out, self.marks.lock()) {
            let ms = idle.as_secs_f64() * 1e3;
            if m.start.is_some() {
                m.idle = Some(m.idle.map_or(ms, |least| least.min(ms)));
            }
        }
        out
    }
    fn wait(&mut self, within: Duration) -> anyhow::Result<bool> {
        self.timed(|| "wait".into(), |d| d.wait(within))
    }
}

/// An application started for one run, and ended with it.
struct App(Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(program: &str, args: &[&str]) -> anyhow::Result<App> {
    let child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(App(child))
}

fn until<T>(limit: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let from = Instant::now();
    loop {
        if let Some(t) = f() {
            return Some(t);
        }
        if from.elapsed() > limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn large(w: &Window) -> bool {
    w.rect.w > 100 && w.rect.h > 80
}

/// The window of one process, once it describes its controls.
fn window_of(desk: &mut dyn Native, app: &App) -> anyhow::Result<Window> {
    let pid = app.0.id();
    let window = until(Duration::from_secs(10), || {
        let w = desk
            .windows()
            .ok()?
            .into_iter()
            .find(|w| w.pid == pid && large(w))?;
        desk.look(Some(w.id)).ok()?;
        Some(w)
    });
    window.ok_or_else(|| anyhow::anyhow!("its window did not appear"))
}

fn named(desk: &mut dyn Native, app: &str) -> Option<Window> {
    desk.windows()
        .ok()?
        .into_iter()
        .find(|w| w.app.to_lowercase().contains(app) && large(w))
}

fn keys(desk: &mut dyn Native, chord: &[&str]) -> anyhow::Result<()> {
    desk.act(&Act::Keys {
        chord: chord.iter().map(|k| k.to_string()).collect(),
    })
}

fn elements(desk: &mut dyn Native, window: u64) -> Vec<Element> {
    desk.look(Some(window))
        .map(|t| t.elements)
        .unwrap_or_default()
}

/// Whether some field of the window holds exactly, or contains, `text`. Each is
/// asked for its text now: a read of the window may be served again for a
/// while, with what a field held before.
fn holds(desk: &mut dyn Native, window: u64, text: &str, whole: bool) -> bool {
    elements(desk, window).iter().any(|e| {
        // Never a label: the key that types a 7 is itself called "7".
        let value = match e.role {
            Role::Field | Role::Terminal => desk.text(e.id, 500).ok().or_else(|| e.value.clone()),
            _ => None,
        };
        value.is_some_and(|v| {
            if whole {
                v.trim() == text
            } else {
                v.contains(text)
            }
        })
    })
}

/// The first row of the long list that is on screen: where it is scrolled to.
fn top(desk: &mut dyn Native, window: u64) -> Option<usize> {
    elements(desk, window)
        .iter()
        .filter(|e| e.showing)
        .filter_map(|e| e.name.strip_prefix("row ")?.parse().ok())
        .min()
}

fn title(desk: &mut dyn Native, window: u64) -> String {
    desk.windows()
        .ok()
        .and_then(|all| all.into_iter().find(|w| w.id == window))
        .map(|w| w.title)
        .unwrap_or_default()
}

/// What a request should change.
enum Want {
    Field {
        text: &'static str,
        whole: bool,
    },
    Exit(i32),
    Scrolled {
        from: usize,
        down: bool,
    },
    /// The editor marks its title as changed; saved, the file holds the text.
    Typed {
        path: String,
        text: &'static str,
    },
    /// Nothing moves and the engine says it is at the end.
    End {
        at: usize,
    },
    Front(&'static str),
    Opened(&'static str),
    Dialog(&'static str),
    Tabs(usize),
    Title(&'static str),
    /// Read from what the application prints once OK is pressed.
    Ticked(&'static str),
}

struct Case {
    name: &'static str,
    request: String,
    /// Kept alive for the run.
    app: Option<App>,
    window: u64,
    want: Want,
}

const CASES: &[&str] = &[
    "press",
    "type",
    "fill",
    "button",
    "scroll-down",
    "scroll-up",
    "scroll-at-end",
    "switch",
    "open",
    "menu",
    "chord",
    "tab",
    "tick",
    "find",
    "close",
];

fn tabs(desk: &mut dyn Native, window: u64) -> usize {
    elements(desk, window)
        .iter()
        .filter(|e| e.role == Role::Tab)
        .count()
}

/// Puts the desktop into the state the request starts from.
fn set(desk: &mut dyn Native, name: &'static str, dir: &std::path::Path) -> anyhow::Result<Case> {
    let file = |f: &str, text: &str| -> anyhow::Result<String> {
        let path = dir.join(f);
        std::fs::write(&path, text)?;
        Ok(path.display().to_string())
    };
    let calculator = |desk: &mut dyn Native| -> anyhow::Result<(Option<App>, Window)> {
        if let Some(w) = named(desk, "calculator") {
            return Ok((None, w));
        }
        let app = start("gnome-calculator", &[])?;
        let w = window_of(desk, &app)?;
        Ok((Some(app), w))
    };
    let editor =
        |desk: &mut dyn Native, files: &[String]| -> anyhow::Result<(Option<App>, Window)> {
            let mut args = vec!["--standalone"];
            args.extend(files.iter().map(String::as_str));
            let app = start("gedit", &args)?;
            let w = window_of(desk, &app)?;
            Ok((Some(app), w))
        };
    let zenity = |desk: &mut dyn Native, args: &[&str]| -> anyhow::Result<(Option<App>, Window)> {
        let app = start("zenity", args)?;
        let w = window_of(desk, &app)?;
        Ok((Some(app), w))
    };
    let list = |desk: &mut dyn Native| {
        let rows: Vec<String> = (1..=ROWS).map(|i| format!("row {i}")).collect();
        let mut args = vec!["--list", "--column=Rows", "--width=400", "--height=500"];
        args.extend(rows.iter().map(String::as_str));
        zenity(desk, &args)
    };
    let focus = |desk: &mut dyn Native, w: &Window| desk.act(&Act::Focus { window: w.id });

    let (request, (app, window), want): (String, _, Want) = match name {
        "press" => {
            let (app, w) = calculator(desk)?;
            focus(desk, &w)?;
            keys(desk, &["escape"])?;
            (
                "press 7".into(),
                (app, w),
                Want::Field {
                    text: "7",
                    whole: true,
                },
            )
        }
        "type" => {
            let path = file("empty.txt", "")?;
            let on = editor(desk, std::slice::from_ref(&path))?;
            (
                "type hello".into(),
                on,
                Want::Typed {
                    path,
                    text: "hello",
                },
            )
        }
        "fill" => {
            let on = zenity(desk, &["--entry", "--text=Name"])?;
            (
                "type hello world".into(),
                on,
                Want::Field {
                    text: "hello world",
                    whole: true,
                },
            )
        }
        "button" => {
            let on = zenity(desk, &["--question", "--text=Continue?"])?;
            ("press Yes".into(), on, Want::Exit(0))
        }
        "scroll-down" | "scroll-up" | "scroll-at-end" => {
            let on = list(desk)?;
            focus(desk, &on.1)?;
            // The list takes the keyboard on its first row.
            keys(desk, &["down"])?;
            if name != "scroll-down" {
                keys(desk, &["ctrl", "end"])?;
                std::thread::sleep(Duration::from_millis(300));
            }
            let at = top(desk, on.1.id)
                .ok_or_else(|| anyhow::anyhow!("no row of the list is described"))?;
            anyhow::ensure!(
                name == "scroll-down" || at > 1,
                "the list did not go to its end"
            );
            match name {
                "scroll-down" => (
                    "scroll down".into(),
                    on,
                    Want::Scrolled {
                        from: at,
                        down: true,
                    },
                ),
                "scroll-up" => (
                    "scroll up".into(),
                    on,
                    Want::Scrolled {
                        from: at,
                        down: false,
                    },
                ),
                _ => ("scroll down".into(), on, Want::End { at }),
            }
        }
        "switch" => {
            let (_, calc) = calculator(desk)?;
            let on = editor(desk, &[file("switch.txt", "a note\n")?])?;
            anyhow::ensure!(calc.id != on.1.id, "one window only");
            ("switch to calculator".into(), on, Want::Front("calculator"))
        }
        "open" => {
            anyhow::ensure!(
                named(desk, "characters").is_none(),
                "characters is already open"
            );
            let on = editor(desk, &[file("open.txt", "a note\n")?])?;
            ("open characters".into(), on, Want::Opened("characters"))
        }
        "menu" => {
            let on = editor(desk, &[file("menu.txt", "a note\n")?])?;
            ("save as".into(), on, Want::Dialog("save"))
        }
        "chord" => {
            let on = editor(desk, &[file("chord.txt", "a note\n")?])?;
            ("press control t".into(), on, Want::Tabs(2))
        }
        "tab" => {
            let files = [file("alpha.txt", "alpha\n")?, file("beta.txt", "beta\n")?];
            let on = editor(desk, &files)?;
            let other = if title(desk, on.1.id).contains("alpha") {
                "beta"
            } else {
                "alpha"
            };
            (format!("click the {other}.txt tab"), on, Want::Title(other))
        }
        "tick" => {
            let on = zenity(
                desk,
                &[
                    "--list",
                    "--checklist",
                    "--column=Pick",
                    "--column=Name",
                    "FALSE",
                    "Alpha",
                    "FALSE",
                    "Bravo",
                ],
            )?;
            ("tick Bravo".into(), on, Want::Ticked("Bravo"))
        }
        "find" => {
            let on = editor(desk, &[file("find.txt", "one\ntwo\nthree\n")?])?;
            (
                "find pizza".into(),
                on,
                Want::Field {
                    text: "pizza",
                    whole: true,
                },
            )
        }
        "close" => {
            let on = zenity(desk, &["--info", "--text=Done"])?;
            ("close window".into(), on, Want::Exit(-1))
        }
        other => anyhow::bail!("no case called {other}"),
    };
    focus(desk, &window)?;
    Ok(Case {
        name,
        request,
        app,
        window: window.id,
        want,
    })
}

/// Whether the change the request asks for is there now.
fn done(desk: &mut dyn Native, case: &mut Case) -> bool {
    let window = case.window;
    let exited = |app: &mut Option<App>| app.as_mut().and_then(|a| a.0.try_wait().ok().flatten());
    match case.want {
        Want::Typed { .. } => title(desk, window).starts_with('*'),
        Want::Field { text, whole } => holds(desk, window, text, whole),
        Want::Exit(code) => {
            exited(&mut case.app).is_some_and(|s| code < 0 || s.code() == Some(code))
        }
        Want::Scrolled { from, down } => {
            top(desk, window).is_some_and(|now| if down { now > from } else { now < from })
        }
        Want::End { .. } => false,
        Want::Front(app) => desk.windows().is_ok_and(|all| {
            all.iter()
                .any(|w| w.focused && w.app.to_lowercase().contains(app))
        }),
        Want::Opened(app) => named(desk, app).is_some(),
        Want::Dialog(word) => desk.windows().is_ok_and(|all| {
            all.iter()
                .any(|w| w.id != window && w.title.to_lowercase().contains(word))
        }),
        Want::Tabs(n) => tabs(desk, window) >= n,
        Want::Title(word) => title(desk, window).contains(word),
        Want::Ticked(_) => false,
    }
}

/// The checks that can only be made once the engine has finished.
fn after(desk: &mut dyn Native, case: &mut Case, said: &str) -> anyhow::Result<Option<bool>> {
    Ok(match case.want {
        Want::Typed { ref path, text } => {
            keys(desk, &["ctrl", "s"])?;
            let saved = until(Duration::from_secs(3), || {
                std::fs::read_to_string(path).ok().filter(|s| !s.is_empty())
            });
            Some(saved.is_some_and(|s| s.trim() == text))
        }
        Want::End { at } => {
            let words = said.to_lowercase();
            Some(top(desk, case.window) == Some(at) && words.contains("end"))
        }
        Want::Ticked(word) => {
            let ok = elements(desk, case.window)
                .into_iter()
                .find(|e| e.role == Role::Button && e.name.ends_with("OK"));
            let (Some(ok), Some(app)) = (ok, case.app.as_mut()) else {
                return Ok(Some(false));
            };
            desk.act(&Act::Press { element: ok.id })?;
            let exited = until(Duration::from_secs(3), || app.0.try_wait().ok().flatten());
            let mut printed = String::new();
            if exited.is_some() {
                if let Some(out) = app.0.stdout.as_mut() {
                    out.read_to_string(&mut printed)?;
                }
            }
            Some(printed.trim() == word)
        }
        _ => None,
    })
}

/// One request through the running pilot.
fn run(
    pilot: &Pilot,
    events: &std::sync::mpsc::Receiver<Event>,
    eye: &mut dyn Native,
    marks: &Mutex<Marks>,
    case: &mut Case,
) -> anyhow::Result<Value> {
    std::thread::sleep(Duration::from_millis(300));
    while events.try_recv().is_ok() {}
    let lock = || {
        marks
            .lock()
            .map_err(|_| anyhow::anyhow!("the clock was poisoned"))
    };
    *lock()? = Marks::default();
    let start = Instant::now();
    lock()?.start = Some(start);
    let now = || start.elapsed().as_secs_f64() * 1e3;
    pilot.ask(case.request.clone());
    let (mut decided, mut reported, mut change) = (None, None, None);
    let (mut said, mut finished_at, mut polls) = (String::new(), None::<Instant>, Vec::new());
    while start.elapsed() < Duration::from_secs(20) {
        match events.recv_timeout(Duration::from_millis(2)) {
            Ok(Event::Proposed { verdict, step, .. }) => {
                decided.get_or_insert_with(now);
                let verdict = format!("{verdict:?}");
                if verdict != "Run" {
                    said = format!("{verdict} {}", step.why);
                    finished_at = Some(Instant::now());
                }
            }
            Ok(Event::Ran { ok, detail, .. }) => {
                if ok {
                    reported.get_or_insert_with(now);
                }
                said = detail;
                finished_at = Some(Instant::now());
            }
            Ok(Event::Reply { text, .. }) | Ok(Event::Paused { reason: text }) => {
                said = text;
                finished_at = Some(Instant::now());
            }
            _ => {}
        }
        // Looking starts once something was sent, so it does not slow the read.
        if change.is_none()
            && (lock()?.calls.iter().any(|c| c.2.starts_with("act ")) || finished_at.is_some())
        {
            let from = Instant::now();
            if done(eye, case) {
                change = Some(now());
            }
            polls.push(from.elapsed().as_secs_f64() * 1e3);
        }
        if let Some(at) = finished_at {
            if change.is_some() || at.elapsed() > Duration::from_millis(1500) {
                break;
            }
        }
    }
    let line = {
        let mut m = lock()?;
        m.start = None;
        let first = m.calls.iter().find(|c| c.2.starts_with("act "));
        let looks: Vec<&(f64, f64, String)> = m.calls.iter().filter(|c| c.2 == "look").collect();
        json!({
            "case": case.name,
            "request": case.request,
            "received_ms": 0.0,
            "read_ms": looks.first().map(|(at, took, _)| at + took),
            "looks": looks.len(),
            "looking_ms": looks.iter().map(|l| l.1).sum::<f64>(),
            "decided_ms": decided,
            "sent_ms": first.map(|(at, took, _)| at + took),
            "calls": m.calls.iter().map(|(at, took, call)| json!([at, took, call])).collect::<Vec<_>>(),
            "change_ms": change,
            "change_check_ms": support::timing(&polls)["median"],
            "done_ms": reported,
            "idle_least_ms": m.idle,
            "said": said,
        })
    };
    let mut line = line;
    let late = after(eye, case, &said)?;
    line["finished"] = json!(late.unwrap_or(change.is_some()));
    line["load"] = json!(support::load());
    Ok(line)
}

/// How long each part of a run took, from the marks of one line.
fn parts(line: &Value) -> [(&'static str, Option<f64>); 7] {
    let at = |key: &str| line[key].as_f64();
    let span = |from: &str, to: &str| Some(at(to)? - at(from)?);
    [
        ("read", at("read_ms")),
        ("decide", span("read_ms", "decided_ms")),
        ("send", span("decided_ms", "sent_ms")),
        ("change", span("sent_ms", "change_ms")),
        ("report", span("sent_ms", "done_ms")),
        ("to change", at("change_ms")),
        ("to done", at("done_ms")),
    ]
}

fn main() -> anyhow::Result<()> {
    if !cfg!(target_os = "linux") {
        println!("desktop raises its own desktop on Linux only; nothing measured");
        return Ok(());
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if support::arg("out").is_none() {
        args.extend(["--out".into(), support::RESULTS.into()]);
    }
    if let Some(finished) = stage::enter(&args, &support::out())? {
        anyhow::ensure!(finished, "the desktop bench did not finish");
        return Ok(());
    }
    let report = support::Report::start("desktop");
    let runs = support::number("runs", 5);
    let only = support::arg("only");
    let mut eye = native()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let marks = Arc::new(Mutex::new(Marks::default()));
    let theirs = marks.clone();
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: Box::new(Tap {
                desk: native()?,
                marks: theirs,
            }),
            watch: Box::new(Watch::new()),
            store: Store::open(&path, 1)?,
            brain: Brain::new(Config {
                // All are built-in commands: no model server is asked.
                local: support::NO_MODEL.into(),
                ..Config::default()
            })?,
            apps: apps::installed(),
        })
    })?;
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);

    let mut lines = Vec::new();
    // In turns, so a slow spell of the machine falls on every case alike.
    for _ in 0..runs {
        for &name in CASES
            .iter()
            .filter(|n| only.as_deref().is_none_or(|o| o == **n))
        {
            let line = match set(eye.as_mut(), name, dir.path()) {
                Ok(mut case) => {
                    let line = run(&pilot, &events, eye.as_mut(), &marks, &mut case)?;
                    if matches!(case.want, Want::Opened(_) | Want::Dialog(_)) {
                        if let Want::Opened(app) = case.want {
                            if let Some(w) = named(eye.as_mut(), app) {
                                eye.act(&Act::Focus { window: w.id })?;
                                keys(eye.as_mut(), &["ctrl", "q"])?;
                                until(Duration::from_secs(5), || {
                                    named(eye.as_mut(), app).is_none().then_some(())
                                });
                            }
                        }
                    }
                    line
                }
                // The desktop could not be set up: not a result of the engine.
                Err(e) => json!({"case": name, "setup_failed": e.to_string()}),
            };
            println!("{line}");
            lines.push(line);
        }
    }
    pilot.stop();

    let mut results = Map::new();
    for &name in CASES {
        let mine: Vec<&Value> = lines
            .iter()
            .filter(|l| l["case"] == name && l["finished"].is_boolean())
            .collect();
        let finished = mine.iter().filter(|l| l["finished"] == true).count();
        let mut case = json!({
            "finished": support::share(finished, mine.len()),
            "setup_failed": lines.iter().filter(|l| l["case"] == name && l["setup_failed"].is_string()).count(),
        });
        for i in 0..parts(&Value::Null).len() {
            let part = parts(&Value::Null)[i].0;
            let ms: Vec<f64> = mine.iter().filter_map(|l| parts(l)[i].1).collect();
            case[part] = support::timing(&ms);
        }
        support::show(&format!("{name}: finished"), &case["finished"]);
        results.insert(name.into(), case);
    }
    let ran: Vec<&Value> = lines
        .iter()
        .filter(|l| l["finished"].is_boolean())
        .collect();
    let finished = ran.iter().filter(|l| l["finished"] == true).count();
    let mut all = json!({"finished": support::share(finished, ran.len())});
    for i in 0..parts(&Value::Null).len() {
        let part = parts(&Value::Null)[i].0;
        // Times of the runs that did what was asked.
        let ms: Vec<f64> = ran
            .iter()
            .filter(|l| l["finished"] == true)
            .filter_map(|l| parts(l)[i].1)
            .collect();
        all[part] = support::timing(&ms);
        support::show(&format!("all finished runs: {part}"), &all[part]);
    }
    support::show("all runs finished", &all["finished"]);
    results.insert("all".into(), all);
    let file = report.write(results.into())?;
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(file.with_extension("jsonl"), text)?;
    Ok(())
}
