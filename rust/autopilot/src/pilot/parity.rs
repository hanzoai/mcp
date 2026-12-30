//! Behaviour a person relies on, each proved against a simulated desktop. The
//! desktop records every act; nothing reaches a real screen.

mod agent;
mod cost;
mod cover;
mod field;
mod finish;
mod live;
mod permission;
mod plan;
mod pointer;
mod question;
mod real;
mod takeover;

use super::*;
use crate::apps::App;
use crate::brain::stub::Stub;
use crate::brain::Config;
use crate::memory::Store;
use crate::{Act, Element, Rect, Role, Verdict, Window};
use hanzo_computer::{Screen, Shot, Tree, Word};

/// A wait this long is a hang.
const HUNG: Duration = Duration::from_secs(60);
/// A model server nobody runs: rules work, a model request fails.
const NONE: &str = "http://127.0.0.1:1/v1";
/// The reply to `status` when no terminal is open.
const FENCE: &str = "No terminal";

/// The calculator's process.
const PID: u32 = 100;

fn control(id: u64, role: Role, name: &str, x: i32, y: i32) -> Element {
    Element {
        id,
        role,
        name: name.into(),
        value: None,
        rect: Rect { x, y, w: 8, h: 8 },
        window: 1,
        pid: PID,
        enabled: true,
        focused: false,
        showing: true,
        secret: false,
        on: None,
        within: Vec::new(),
    }
}

fn window(id: u64, app: &str, focused: bool) -> Window {
    Window {
        id,
        pid: PID + id as u32 - 1,
        app: app.into(),
        title: app.into(),
        rect: Rect {
            x: 0,
            y: 0,
            w: 400,
            h: 300,
        },
        focused,
    }
}

/// One application window of buttons above a display.
struct Desk {
    /// Front first.
    windows: Vec<Window>,
    elements: Vec<Element>,
    sent: Vec<Act>,
    pointer: (i32, i32),
    /// `None` when the system cannot tell.
    idle: Option<Duration>,
    /// Acts are accepted and change nothing.
    deaf: bool,
    /// An act gets no reply.
    lost: bool,
    /// How long an act takes.
    slow: Duration,
    /// How long a look at a window takes.
    slow_look: Duration,
    /// Looks at a window's controls so far.
    looks: usize,
    /// When the person last touched the computer, if the test says.
    touched: Option<std::time::Instant>,
    /// The desktop as `wait` last reported it.
    reported: u64,
    /// Waits for the screen to rest: the fallback where nothing proves an act.
    quiet: usize,
    /// Controls say nothing of what is in them.
    mute: bool,
    /// Calls that read the window list.
    lists: usize,
    /// Runs after each act, for what the desktop or the person does next.
    then: Option<fn(&Fake)>,
}

/// The number the button named `n` has, for the digits.
fn digit(n: u64) -> u64 {
    n + 1
}

const PLUS: u64 = 11;
const EQUALS: u64 = 12;
const DISPLAY: u64 = 20;
const TRASH: u64 = 30;
const DELETE: u64 = 31;

/// Where the button with number `id` is drawn.
fn at(id: u64) -> (i32, i32) {
    (10 * id as i32, 10)
}

fn desk() -> Desk {
    let names = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "+", "="];
    let mut elements: Vec<Element> = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let (x, y) = at(i as u64 + 1);
            control(i as u64 + 1, Role::Button, n, x, y)
        })
        .collect();
    elements.push(control(DISPLAY, Role::Text, "display", 200, 10));
    elements.push(control(TRASH, Role::Button, "Move to Trash", 300, 10));
    elements.push(control(
        DELETE,
        Role::Button,
        "Delete",
        at(DELETE).0,
        at(DELETE).1,
    ));
    Desk {
        windows: vec![window(1, "calculator", true)],
        elements,
        sent: Vec::new(),
        pointer: (0, 0),
        idle: Some(Duration::from_secs(3600)),
        deaf: false,
        lost: false,
        slow: Duration::ZERO,
        slow_look: Duration::ZERO,
        looks: 0,
        touched: None,
        reported: 0,
        lists: 0,
        quiet: 0,
        mute: false,
        then: None,
    }
}

impl Desk {
    fn element(&mut self, id: u64) -> Option<&mut Element> {
        self.elements.iter_mut().find(|e| e.id == id)
    }

    /// What a platform would report a change of.
    fn print(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};
        let mut h = DefaultHasher::new();
        format!("{:?}{:?}", self.windows, self.elements).hash(&mut h);
        h.finish()
    }

    fn append(&mut self, id: u64, text: &str) {
        if let Some(e) = self.element(id) {
            e.value = Some(e.value.take().unwrap_or_default() + text);
        }
    }

    fn apply(&mut self, act: &Act) {
        match act {
            Act::Press { element } => {
                let name = self.element(*element).map(|e| e.name.clone());
                self.append(DISPLAY, &name.unwrap_or_default());
            }
            Act::Click { x, y, .. } => {
                let name = self
                    .elements
                    .iter()
                    .find(|e| e.rect.holds(*x, *y))
                    .map(|e| e.name.clone());
                self.append(DISPLAY, &name.unwrap_or_default());
            }
            Act::Type { text } => {
                let into = self.elements.iter().find(|e| e.focused).map(|e| e.id);
                if let Some(id) = into {
                    self.append(id, text);
                }
            }
            Act::Scroll { .. } => self.append(DISPLAY, "scrolled"),
            Act::Keys { chord } => self.append(DISPLAY, &chord.join("+")),
            Act::Open { target } => {
                for w in &mut self.windows {
                    w.focused = false;
                }
                let id = 1 + self.windows.len() as u64;
                self.windows.insert(0, window(id, target, true));
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
struct Fake(Arc<Mutex<Desk>>);

impl Fake {
    fn desk(&self) -> MutexGuard<'_, Desk> {
        lock(&self.0)
    }

    fn sent(&self) -> Vec<Act> {
        self.desk().sent.clone()
    }
}

impl Native for Fake {
    fn windows(&mut self) -> Result<Vec<Window>> {
        let mut desk = self.desk();
        desk.lists += 1;
        Ok(desk.windows.clone())
    }

    fn look(&mut self, _window: Option<u64>) -> Result<Tree> {
        let slow = self.desk().slow_look;
        std::thread::sleep(slow);
        let mut desk = self.desk();
        desk.looks += 1;
        let window = desk
            .windows
            .iter()
            .find(|w| w.focused)
            .cloned()
            .ok_or_else(|| anyhow!("no window"))?;
        let mut elements = desk.elements.clone();
        for e in &mut elements {
            (e.window, e.pid) = (window.id, window.pid);
            if desk.mute {
                e.value = None;
            }
        }
        Ok(Tree { window, elements })
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }

    fn text(&mut self, _element: u64, _tail: usize) -> Result<String> {
        Err(anyhow!("no terminal"))
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        let (slow, then) = {
            let mut desk = self.desk();
            // Text arrives a character at a time; it is one Type here.
            match (desk.sent.last_mut(), act) {
                (Some(Act::Type { text }), Act::Type { text: more }) => text.push_str(more),
                _ => desk.sent.push(act.clone()),
            }
            if !desk.deaf {
                desk.apply(act);
            }
            (desk.slow, desk.then)
        };
        std::thread::sleep(slow);
        if let Some(then) = then {
            then(self);
        }
        if self.desk().lost {
            return Err(hanzo_computer::Unsure.into());
        }
        Ok(())
    }

    /// The closed menu commands.
    fn menu(&mut self, _window: Option<u64>) -> Result<Vec<Element>> {
        Ok(self
            .desk()
            .elements
            .iter()
            .filter(|e| e.role == Role::Item && !e.showing)
            .cloned()
            .collect())
    }

    fn read(&mut self, _rect: Option<Rect>) -> Result<Vec<Word>> {
        Ok(Vec::new())
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        Ok(Vec::new())
    }

    /// Front first; the Dock's window passes clicks through.
    fn over(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        Ok(self
            .desk()
            .windows
            .iter()
            .find(|w| w.app != "Dock" && w.rect.holds(x, y))
            .map(|w| w.id))
    }

    fn wait(&mut self, within: Duration) -> Result<bool> {
        if within == Duration::from_millis(80) {
            self.desk().quiet += 1;
        }
        let start = std::time::Instant::now();
        loop {
            {
                let mut desk = self.desk();
                let now = desk.print();
                if now != desk.reported {
                    desk.reported = now;
                    return Ok(true);
                }
            }
            if start.elapsed() >= within {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A picture that changes with the desk, as the pixels do.
    fn shot(&mut self, _rect: Option<Rect>) -> Result<Shot> {
        let print = self.desk().print().to_le_bytes();
        Ok(Shot {
            w: 16,
            h: 4,
            rgba: print.into_iter().cycle().take(256).collect(),
        })
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok((1920, 1080))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        Ok(self.desk().pointer)
    }

    fn idle(&mut self) -> Result<Duration> {
        let desk = self.desk();
        if let Some(touched) = desk.touched {
            return Ok(touched.elapsed());
        }
        desk.idle.ok_or_else(|| anyhow!("no idle time here"))
    }
}

impl Scan for Fake {
    fn scan(&mut self, _native: &mut dyn Native) -> Result<Vec<Terminal>> {
        Ok(Vec::<Terminal>::new())
    }
}

struct Rig {
    pilot: Pilot,
    desk: Fake,
    events: Receiver<Event>,
    home: tempfile::TempDir,
}

/// A pilot over `desk` in `mode`, asking models at `local`.
fn start(desk: Desk, mode: Mode, local: &str) -> Rig {
    paced(desk, mode, local, Duration::from_millis(200))
}

/// The same, with `settle` as the time an act has to show.
fn paced(desk: Desk, mode: Mode, local: &str, settle: Duration) -> Rig {
    let desk = Fake(Arc::new(Mutex::new(desk)));
    let home = tempfile::tempdir().expect("dir");
    let path = home.path().join("memory/autopilot.db");
    let config = Config {
        local: local.into(),
        ..Config::default()
    };
    let theirs = desk.clone();
    let pace = Pace {
        tick: Duration::from_millis(20),
        quiet: Duration::from_millis(400),
        settle,
        open: Duration::from_millis(300),
        ..Pace::default()
    };
    let notes = |name: &str| App {
        name: name.into(),
        id: name.to_lowercase(),
    };
    let apps = vec![notes("Notes"), notes("Mail")];
    let pilot = Pilot::paced(
        move || {
            Ok(Parts {
                native: Box::new(theirs.clone()),
                watch: Box::new(theirs),
                store: Store::open(&path, 30)?,
                brain: Brain::new(config)?,
                apps,
            })
        },
        pace,
    )
    .expect("start");
    let events = pilot.subscribe();
    pilot.set_mode(mode);
    Rig {
        pilot,
        desk,
        events,
        home,
    }
}

fn rig(desk: Desk, mode: Mode) -> Rig {
    start(desk, mode, NONE)
}

impl Rig {
    fn next(&self, what: &str, seen: &[Event]) -> Event {
        self.events
            .recv_timeout(HUNG)
            .unwrap_or_else(|_| panic!("no {what} in {seen:?}"))
    }

    /// Everything said up to the moment the pilot has nothing left to do for
    /// what it was asked. A `status` request is answered after all before it.
    fn heard(&self) -> Vec<Event> {
        self.pilot.ask("status");
        let mut seen = Vec::new();
        loop {
            let event = self.next("end", &seen);
            if matches!(&event, Event::Reply { text, .. } if text.contains(FENCE)) {
                return seen;
            }
            // The goals' own record of it is not what was said or done.
            if !matches!(event, Event::Goal { .. }) {
                seen.push(event);
            }
        }
    }

    /// Waits for the next step's result.
    fn until_ran(&self) {
        while !matches!(self.next("result", &[]), Event::Ran { .. }) {}
    }

    /// Asks and waits until it is done with.
    fn say(&self, text: &str) -> Vec<Event> {
        self.pilot.ask(text);
        self.heard()
    }

    /// Gives the word on a held step and waits until it is done with.
    fn give(&self, step: u64, allow: bool, always: bool) -> Vec<Event> {
        self.pilot.answer(step, allow, always);
        self.heard()
    }

    fn pending(&self) -> Vec<Pending> {
        self.pilot.snapshot().pending
    }

    /// The one step waiting for the person.
    fn held(&self) -> Pending {
        let pending = self.pending();
        assert_eq!(pending.len(), 1, "one step waits: {pending:?}");
        pending[0].clone()
    }

    fn sent(&self) -> Vec<Act> {
        self.desk.sent()
    }
}

/// Whether the first step run did what it was for.
fn done(events: &[Event]) -> Option<bool> {
    events.iter().find_map(|e| match e {
        Event::Ran { ok, .. } => Some(*ok),
        _ => None,
    })
}

fn replies(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Reply { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn proposals(events: &[Event]) -> Vec<(Step, Verdict)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Proposed { step, verdict, .. } => Some((step.clone(), verdict.clone())),
            _ => None,
        })
        .collect()
}

/// A model that always chooses the first control it is offered.
fn first_choice() -> Stub {
    Stub::hanzod("zen7", serde_json::json!({"id": "c1"}))
}

/// A model that takes `time` over every choice and then answers `id`.
fn slow_model(time: Duration, id: &'static str) -> Stub {
    use crate::brain::stub;
    Stub::on("127.0.0.1", move |r| {
        if r.line.contains("/engine/status") {
            stub::ok(serde_json::json!({"active_models": [{"id": "zen7", "loaded": true}]}))
        } else if r.line.contains("/models") {
            stub::ok(serde_json::json!({"data": [{"id": "zen7", "loaded": true}]}))
        } else {
            std::thread::sleep(time);
            stub::chat(serde_json::json!({"id": id}))
        }
    })
}

/// How many times a model was asked for anything.
fn model_calls(stub: &Stub) -> usize {
    lock(&stub.seen)
        .iter()
        .filter(|r| r.line.starts_with("POST"))
        .count()
}

fn keys(chord: &[&str]) -> Act {
    Act::Keys {
        chord: chord.iter().map(|k| k.to_string()).collect(),
    }
}

fn typed(text: &str) -> Act {
    Act::Type { text: text.into() }
}

/// The key that goes with undo, copy and the like on this system.
const COMMAND: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

fn press(element: u64) -> Act {
    Act::Press { element }
}

/// Whether `act` presses or clicks the button with number `id`.
fn hits(act: &Act, id: u64) -> bool {
    let (x, y) = at(id);
    match act {
        Act::Press { element } => *element == id,
        Act::Click { x: a, y: b, .. } => (x..x + 8).contains(a) && (y..y + 8).contains(b),
        _ => false,
    }
}
