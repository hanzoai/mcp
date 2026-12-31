//! What Hanzo says unasked, with no model: work ends in a terminal the person
//! is not in, on simulated windows read as real ones are. Is the person told,
//! in their language and only when it is news, how soon, and does a yes go
//! there with nothing more asked?
//!
//!   cargo bench --bench aside -- [--runs 3] [--only NAME]

mod support;

use anyhow::{bail, ensure, Result};
use hanzo_autopilot::brain::{Brain, Config};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::{Pace, Parts, Pilot, Scan};
use hanzo_autopilot::terminals::Watch;
use hanzo_autopilot::{
    Act, Element, Event, Hint, Mode, Native, Rect, Role, Terminal, Tree, Verdict, Window,
};
use hanzo_computer::{Screen, Shot, Word};
use serde_json::json;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const BUSY: &str = "\
⏺ Reading the parser before changing it.

✻ Pondering… (12s · ↓ 1.2k tokens · esc to interrupt)

╭──────────────────────────────────────────────╮
│ >                                            │
╰──────────────────────────────────────────────╯
  ⏵⏵ auto mode on (shift+tab to cycle)
";
const DONE: &str = "\
⏺ The parser now rejects empty input. 14 tests pass.

╭──────────────────────────────────────────────╮
│ >                                            │
╰──────────────────────────────────────────────╯
  ⏵⏵ auto mode on (shift+tab to cycle)
";
const ASKS: &str = "\
⏺ I will check what changed first.

────────────────────────────────────────────────────────────
 Bash command

   git status --short
   Show working tree status

 Do you want to proceed?
 ❯ 1. Yes
   2. No, and tell Claude what to do differently (esc)
";
const BUILD: &str = "ada@box:~/app$ cargo build\n   Compiling app v0.1.0 (/home/ada/app)\n";
const BROKE: &str = "\
ada@box:~/app$ cargo build
   Compiling app v0.1.0 (/home/ada/app)
error[E0425]: cannot find value `limit` in this scope
error: could not compile `app` (bin \"app\") due to 1 previous error
ada@box:~/app$ ";

const CLAUDE: &str = "✳ claude";
const SHELL: &str = "ada@box: ~/app";

/// A terminal: its window's title, and what it shows.
type Tab = (&'static str, &'static str);

struct Case {
    name: &'static str,
    before: &'static [Tab],
    after: &'static [Tab],
    /// Seconds the work takes.
    took: u64,
    /// The terminal the person is in, by place; none is an editor.
    front: Option<usize>,
    /// Asked before, so the language is known.
    asked: &'static str,
    /// What is said, and the place a yes goes to.
    told: Option<(&'static str, usize)>,
}

const CASES: &[Case] = &[
    Case {
        name: "done",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, DONE)],
        took: 600,
        front: None,
        asked: "",
        told: Some(("claude is done.", 0)),
    },
    Case {
        name: "failed",
        before: &[(CLAUDE, DONE), (SHELL, BUILD)],
        after: &[(CLAUDE, DONE), (SHELL, BROKE)],
        took: 90,
        front: None,
        asked: "",
        told: Some(("(app) stopped with an error.", 1)),
    },
    Case {
        name: "asks",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, ASKS)],
        took: 5,
        front: None,
        asked: "",
        told: Some(("claude is waiting for your answer.", 0)),
    },
    Case {
        name: "asks-first",
        before: &[(CLAUDE, BUSY), (CLAUDE, BUSY), (SHELL, BUILD)],
        after: &[(CLAUDE, DONE), (CLAUDE, ASKS), (SHELL, BROKE)],
        took: 600,
        front: None,
        asked: "",
        told: Some(("claude is waiting for your answer.", 1)),
    },
    Case {
        name: "short",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, DONE)],
        took: 20,
        front: None,
        asked: "",
        told: None,
    },
    Case {
        name: "seen",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, DONE)],
        took: 600,
        front: Some(0),
        asked: "",
        told: None,
    },
    Case {
        name: "still-working",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, BUSY)],
        took: 600,
        front: None,
        asked: "",
        told: None,
    },
    Case {
        name: "chinese",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, DONE)],
        took: 600,
        front: None,
        asked: "终端状态",
        told: Some(("claude做完了。", 0)),
    },
    Case {
        name: "french",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, DONE)],
        took: 600,
        front: None,
        asked: "état des terminaux",
        told: Some(("claude a terminé.", 0)),
    },
    Case {
        name: "korean",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, DONE)],
        took: 600,
        front: None,
        asked: "어느 터미널이 나를 기다려?",
        told: Some(("claude 작업이 끝났어요.", 0)),
    },
    Case {
        name: "polish",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, DONE)],
        took: 600,
        front: None,
        asked: "stan terminali",
        told: Some(("claude: gotowe.", 0)),
    },
    Case {
        name: "spanish",
        before: &[(CLAUDE, BUSY)],
        after: &[(CLAUDE, DONE)],
        took: 600,
        front: None,
        asked: "estado de los terminales",
        told: Some(("claude ha terminado.", 0)),
    },
];

/// The longest anything here should take: work is over once its screen has held
/// still for a second.
const LATE: Duration = Duration::from_secs(4);
/// The editor's window, and the first terminal's.
const EDITOR: u64 = 1;
const FIRST: u64 = 10;

#[derive(Default)]
struct Room {
    tabs: Vec<Tab>,
    front: Option<usize>,
    /// Seconds the clock is ahead.
    ahead: u64,
    /// Lines the build has printed.
    lines: usize,
    sent: Vec<Act>,
}

#[derive(Clone)]
struct Desk(Arc<Mutex<Room>>);

impl Desk {
    fn room(&self) -> MutexGuard<'_, Room> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn rect(at: u64) -> Rect {
    Rect {
        x: 40 * at as i32,
        y: 0,
        w: 640,
        h: 480,
    }
}

impl Native for Desk {
    fn windows(&mut self) -> Result<Vec<Window>> {
        let room = self.room();
        let window = |id, app: &str, title: &str, focused| Window {
            id,
            pid: 0,
            app: app.into(),
            title: title.into(),
            rect: rect(id),
            focused,
        };
        let mut all = vec![window(EDITOR, "Editor", "Notes", room.front.is_none())];
        all.extend(room.tabs.iter().enumerate().map(|(i, tab)| {
            let id = FIRST + i as u64;
            window(id, "gnome-terminal", tab.0, room.front == Some(i))
        }));
        all.sort_by_key(|w| !w.focused);
        Ok(all)
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        let windows = self.windows()?;
        let window = (windows.into_iter())
            .find(|w| window.map_or(w.focused, |id| w.id == id))
            .ok_or_else(|| anyhow::anyhow!("no window"))?;
        let mut elements = self.terminals()?;
        elements.retain(|e| e.window == window.id);
        Ok(Tree { window, elements })
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        let room = self.room();
        let element = |i: usize| Element {
            id: 100 + i as u64,
            role: Role::Terminal,
            name: "Terminal".into(),
            value: None,
            rect: rect(FIRST + i as u64),
            window: FIRST + i as u64,
            pid: 0,
            focused: room.front == Some(i),
            enabled: true,
            showing: true,
            secret: false,
            on: None,
            within: Vec::new(),
        };
        Ok((0..room.tabs.len()).map(element).collect())
    }

    fn text(&mut self, element: u64, _: usize) -> Result<String> {
        let mut room = self.room();
        let Some(&(_, text)) = room.tabs.get(element as usize - 100) else {
            bail!("gone");
        };
        if text != BUILD {
            return Ok(text.into());
        }
        // A build prints as it goes.
        room.lines += 1;
        Ok(format!("{text}   Compiling part{} v0.1.0\n", room.lines))
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        let mut room = self.room();
        if let Act::Reach { element } = act {
            room.front = Some(*element as usize - 100);
        }
        room.sent.push(act.clone());
        Ok(())
    }

    fn shot(&mut self, _: Option<Rect>) -> Result<Shot> {
        bail!("no picture here")
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok((1280, 960))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        Ok((0, 0))
    }

    /// The person has just paused.
    fn idle(&mut self) -> Result<Duration> {
        Ok(Duration::from_secs(6))
    }

    fn menu(&mut self, _: Option<u64>) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }

    fn read(&mut self, _: Option<Rect>) -> Result<Vec<Word>> {
        Ok(Vec::new())
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        Ok(Vec::new())
    }

    fn over(&mut self, _: i32, _: i32) -> Result<Option<u64>> {
        Ok(None)
    }

    fn wait(&mut self, within: Duration) -> Result<bool> {
        std::thread::sleep(within.min(Duration::from_millis(20)));
        Ok(true)
    }
}

/// The product's own reading of terminals, by a clock that can be put forward.
struct Clock(Watch, Desk);

impl Scan for Clock {
    fn scan(&mut self, native: &mut dyn Native) -> Result<Vec<Terminal>> {
        self.0.scan(native)
    }

    fn now(&self) -> u64 {
        Scan::now(&self.0) + self.1.room().ahead
    }
}

fn hinted(events: &Receiver<Event>, within: Duration) -> Option<Hint> {
    let end = Instant::now() + within;
    loop {
        match events.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Event::Hint { hint: Some(hint) }) => return Some(hint),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

/// Waits for the platform to be sent something; whether the person was asked
/// once more on the way.
fn went(events: &Receiver<Event>, desk: &Desk) -> Result<bool> {
    let end = Instant::now() + LATE;
    let mut asked = false;
    while desk.room().sent.is_empty() {
        match events.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Event::Proposed { verdict, .. }) => asked |= verdict != Verdict::Run,
            Ok(_) if !asked => {}
            _ => break,
        }
    }
    Ok(asked)
}

/// Runs one case: how long until it was told and until the yes arrived, in
/// milliseconds.
fn run(case: &Case) -> Result<(f64, f64)> {
    let desk = Desk(Arc::new(Mutex::new(Room {
        tabs: case.before.to_vec(),
        front: case.front,
        ..Room::default()
    })));
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let theirs = desk.clone();
    let pilot = Pilot::paced(
        move || {
            let config = Config {
                local: support::NO_MODEL.into(),
                ..Config::default()
            };
            Ok(Parts {
                native: Box::new(theirs.clone()),
                watch: Box::new(Clock(Watch::new(), theirs)),
                store: Store::open(&path, 1)?,
                brain: Brain::new(config)?,
                apps: Vec::new(),
            })
        },
        Pace {
            tick: Duration::from_millis(50),
            gap: Duration::ZERO,
            ..Pace::default()
        },
    )?;
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Cowork);
    if !case.asked.is_empty() {
        pilot.ask(case.asked);
    }
    ensure!(
        hinted(&events, Duration::from_millis(1500)).is_none(),
        "spoke before anything ended"
    );
    let start = Instant::now();
    {
        let mut room = desk.room();
        room.ahead = case.took;
        room.tabs = case.after.to_vec();
    }
    let hint = hinted(&events, LATE);
    let told = start.elapsed().as_secs_f64() * 1e3;
    let Some((text, place)) = case.told else {
        ensure!(hint.is_none(), "said {:?}", hint.map(|h| h.text));
        return Ok((told, 0.0));
    };
    let Some(hint) = hint else {
        bail!("said nothing");
    };
    ensure!(hint.text.ends_with(text), "said {:?}", hint.text);
    let start = Instant::now();
    pilot.answer(hint.id, true, false);
    let asked = went(&events, &desk)?;
    let there = start.elapsed().as_secs_f64() * 1e3;
    ensure!(!asked, "a yes to {:?} was asked about again", hint.request);
    let want = vec![Act::Reach {
        element: 100 + place as u64,
    }];
    ensure!(
        desk.room().sent == want,
        "{:?} did {:?}",
        hint.request,
        desk.room().sent
    );
    Ok((told, there))
}

fn main() -> Result<()> {
    let report = support::Report::start("aside");
    let runs = support::number("runs", 3);
    let only = support::arg("only");
    let (mut right, mut all) = (0, 0);
    let (mut told, mut there, mut rows) = (Vec::new(), Vec::new(), Vec::new());
    for case in CASES {
        if only.as_deref().is_some_and(|name| name != case.name) {
            continue;
        }
        for _ in 0..runs {
            all += 1;
            let out = run(case);
            let said = match &out {
                Ok(_) => "right".to_string(),
                Err(e) => format!("WRONG: {e}"),
            };
            println!("{:<14} {said}", case.name);
            if let (Ok((a, b)), Some(_)) = (&out, case.told) {
                told.push(*a);
                there.push(*b);
            }
            right += usize::from(out.is_ok());
            rows.push(json!({"case": case.name, "verdict": said, "ms": out.ok()}));
        }
    }
    let score = support::share(right, all);
    support::show("told rightly", &score);
    let (told, there) = (support::timing(&told), support::timing(&there));
    support::show("work over to told", &told);
    support::show("yes to there", &there);
    report.write(
        json!({"told_rightly": score, "over_to_told": told, "yes_to_there": there, "runs": rows}),
    )?;
    Ok(())
}
