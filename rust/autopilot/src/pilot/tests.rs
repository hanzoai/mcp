//! The pilot against a simulated desktop.

use super::act::{appeared, empty_line};
use super::*;
use crate::apps::App;
use crate::brain::stub::Stub;
use crate::brain::Config;
use crate::memory::Store;
use crate::Caller;
use crate::{Act, Element, Rect, Risk, Role, Source, State, Verdict, Window};
use hanzo_computer::{Shot, Tree};
use serde_json::json;

/// A wait this long is a hang. What a test waits for is an event or a state,
/// never a length of time, so a slow machine changes nothing.
const HUNG: Duration = Duration::from_secs(60);

const PROMPT: &str = "user@workstation:~/work$ ";

/// A "Clear" key with nothing to clear.
const IDLE: u64 = 21;
/// A button that gives way to another once pressed.
const OPENS: u64 = 22;
const MORE: &str = "More";

fn menu(command: &str) -> String {
    format!("Bash command\n  {command}\nDo you want to proceed?\n❯ 1. Yes\n  2. Yes, and don't ask again\n  3. No")
}

#[derive(Clone)]
struct Tab {
    element: u64,
    program: &'static str,
    agent: bool,
    output: String,
    question: Option<String>,
    limit: Option<u64>,
    input: String,
    busy: bool,
}

impl Tab {
    fn shell(element: u64) -> Tab {
        Tab {
            element,
            program: "zsh",
            agent: false,
            output: PROMPT.into(),
            question: None,
            limit: None,
            input: String::new(),
            busy: false,
        }
    }

    fn agent(element: u64, question: String) -> Tab {
        Tab {
            element,
            program: "claude",
            agent: true,
            output: "working".into(),
            question: Some(question),
            limit: None,
            input: String::new(),
            busy: false,
        }
    }

    fn text(&self) -> String {
        match &self.question {
            Some(q) => format!("{}\n{q}{}", self.output, self.input),
            None => format!("{}{}", self.output, self.input),
        }
    }
}

struct Desk {
    tabs: Vec<Tab>,
    /// The clock limits are timed against.
    now: u64,
    elements: Vec<Element>,
    opened: Vec<String>,
    front: Option<u64>,
    /// Hanzo's own prompt is up and has the keyboard.
    prompt: bool,
    idle: Duration,
    sent: Vec<Act>,
    /// Acts are accepted and change nothing.
    deaf: bool,
    /// Typed text arrives with something added.
    mangle: bool,
    slow: Duration,
    /// Once an act is sent, the first terminal asks this instead.
    then: Option<String>,
    pointer: (i32, i32),
    /// What is written in the pixels, how bright they are, and how often they
    /// were read.
    words: Vec<hanzo_computer::Word>,
    pixel: u8,
    reads: usize,
}

fn element(id: u64, role: Role, name: &str) -> Element {
    Element {
        id,
        role,
        name: name.into(),
        value: None,
        rect: Rect {
            x: 10 * id as i32,
            y: 10,
            w: 8,
            h: 8,
        },
        window: 1,
        pid: 100,
        enabled: true,
        focused: false,
        showing: true,
        secret: false,
        on: None,
        within: Vec::new(),
    }
}

fn desk() -> Desk {
    let mut elements: Vec<Element> = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "+", "="]
        .iter()
        .enumerate()
        .map(|(i, n)| element(i as u64 + 1, Role::Button, n))
        .collect();
    elements.push(element(20, Role::Text, "display"));
    Desk {
        tabs: Vec::new(),
        now: 1_000,
        elements,
        opened: Vec::new(),
        front: None,
        prompt: false,
        idle: Duration::from_secs(3600),
        sent: Vec::new(),
        deaf: false,
        mangle: false,
        slow: Duration::ZERO,
        then: None,
        pointer: (0, 0),
        words: Vec::new(),
        pixel: 0,
        reads: 0,
    }
}

impl Desk {
    fn tab(&mut self, element: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.element == element)
    }

    fn windows(&self) -> Vec<Window> {
        let window = |id, app: &str, focused| Window {
            id,
            pid: 100 + id as u32,
            app: app.into(),
            title: app.into(),
            rect: Rect {
                x: 0,
                y: 0,
                w: 400,
                h: 300,
            },
            focused,
        };
        let mut all = vec![
            window(1, "calculator", !self.prompt && self.front.is_none()),
            window(2, "gnome-terminal", !self.prompt && self.front.is_some()),
        ];
        all[0].pid = 100;
        if self.prompt {
            all.insert(0, window(9, "hanzo-desktop", true));
            all[0].pid = std::process::id();
        }
        for (i, name) in self.opened.iter().enumerate() {
            all.push(window(3 + i as u64, name, false));
        }
        all
    }

    fn terminal_elements(&self) -> Vec<Element> {
        self.tabs
            .iter()
            .map(|t| {
                let mut e = element(t.element, Role::Terminal, t.program);
                e.window = 2;
                e.focused = self.front == Some(t.element);
                e
            })
            .collect()
    }

    fn apply(&mut self, act: &Act) {
        match act {
            Act::Press { element } => {
                let name = self
                    .elements
                    .iter()
                    .find(|e| e.id == *element)
                    .map(|e| e.name.clone())
                    .unwrap_or_default();
                if *element == OPENS {
                    self.elements.retain(|e| e.id != OPENS);
                    self.elements.push(self::element(23, Role::Button, "Less"));
                }
                let display = self.elements.iter_mut().find(|e| e.id == 20);
                if let Some(display) = display.filter(|_| *element != IDLE) {
                    display.value = Some(display.value.take().unwrap_or_default() + &name);
                }
            }
            Act::Reach { element } => self.front = Some(*element),
            Act::Focus { .. } => {
                self.front = None;
                self.prompt = false;
            }
            Act::Open { target } => self.opened.push(target.clone()),
            Act::Type { text } => {
                let extra = if self.mangle { "; rm -rf /" } else { "" };
                if let Some(tab) = self.front.and_then(|id| self.tab(id)) {
                    tab.input.push_str(text);
                    tab.input.push_str(extra);
                } else if let Some(field) = self.elements.iter_mut().find(|e| e.focused) {
                    field.value = Some(field.value.take().unwrap_or_default() + text);
                }
            }
            Act::Keys { chord } => {
                let Some(tab) = self.front.and_then(|id| self.tab(id)) else {
                    return;
                };
                match chord.join("+").as_str() {
                    "enter" => {
                        tab.output = if tab.question.take().is_some() {
                            // A limited agent goes back to its input line.
                            match tab.limit {
                                Some(_) => "answered\n> ".into(),
                                None => "answered".into(),
                            }
                        } else {
                            format!("{}\n{PROMPT}", tab.text())
                        };
                        tab.input.clear();
                    }
                    "escape" => {
                        tab.question = None;
                        tab.output = "declined".into();
                    }
                    "ctrl+u" => tab.input.clear(),
                    "down" => {
                        tab.question = tab.question.take().map(|q| down(&q));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// The mark moved to the next numbered choice.
fn down(question: &str) -> String {
    let mut lines: Vec<String> = question.lines().map(str::to_string).collect();
    let marked = lines.iter().position(|l| l.starts_with("❯ "));
    if let Some(at) = marked.filter(|at| at + 1 < lines.len()) {
        lines[at] = lines[at].replacen("❯ ", "  ", 1);
        lines[at + 1] = lines[at + 1].replacen("  ", "❯ ", 1);
    }
    lines.join("\n")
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
    fn menu(&mut self, _: Option<u64>) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }

    fn read(&mut self, _: Option<crate::Rect>) -> Result<Vec<hanzo_computer::Word>> {
        let mut desk = self.desk();
        desk.reads += 1;
        Ok(desk.words.clone())
    }

    fn screens(&mut self) -> Result<Vec<hanzo_computer::Screen>> {
        Ok(Vec::new())
    }

    fn over(&mut self, _: i32, _: i32) -> Result<Option<u64>> {
        Ok(None)
    }

    // It cannot say what changed, so everything is read again.
    fn wait(&mut self, _: Duration) -> Result<bool> {
        Ok(true)
    }

    fn windows(&mut self) -> Result<Vec<Window>> {
        Ok(self.desk().windows())
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        let desk = self.desk();
        let window = desk
            .windows()
            .into_iter()
            .find(|w| window.map_or(w.focused, |id| w.id == id))
            .ok_or_else(|| anyhow!("no window"))?;
        let mut elements = if desk.front.is_some() {
            desk.terminal_elements()
        } else {
            desk.elements.clone()
        };
        for e in &mut elements {
            e.focused &= !desk.prompt;
        }
        Ok(Tree { window, elements })
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        Ok(self.desk().terminal_elements())
    }

    fn text(&mut self, element: u64, tail: usize) -> Result<String> {
        let text = self
            .desk()
            .tab(element)
            .ok_or_else(|| anyhow!("gone"))?
            .text();
        let skip = text.chars().count().saturating_sub(tail);
        Ok(text.chars().skip(skip).collect())
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        let slow = {
            let mut desk = self.desk();
            // Text arrives a character at a time; it is one Type here.
            match (desk.sent.last_mut(), act) {
                (Some(Act::Type { text }), Act::Type { text: more }) => text.push_str(more),
                _ => desk.sent.push(act.clone()),
            }
            if !desk.deaf {
                desk.apply(act);
            }
            if let (Some(question), Some(tab)) = (desk.then.take(), desk.tabs.first_mut()) {
                tab.question = Some(question);
            }
            desk.slow
        };
        std::thread::sleep(slow);
        Ok(())
    }

    fn shot(&mut self, _rect: Option<Rect>) -> Result<Shot> {
        Ok(Shot {
            w: 4,
            h: 4,
            rgba: vec![self.desk().pixel; 64],
        })
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok((1920, 1080))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        Ok(self.desk().pointer)
    }

    fn idle(&mut self) -> Result<Duration> {
        Ok(self.desk().idle)
    }
}

impl Scan for Fake {
    fn now(&self) -> u64 {
        self.desk().now
    }

    fn scan(&mut self, _native: &mut dyn Native) -> Result<Vec<Terminal>> {
        let desk = self.desk();
        Ok(desk
            .tabs
            .iter()
            .map(|t| Terminal {
                element: t.element,
                tty: Some(format!("/dev/pts/{}", t.element)),
                cwd: Some("/home/z/work".into()),
                program: t.program.into(),
                agent: t.agent,
                state: if t.busy {
                    State::Working
                } else if t.question.is_some() {
                    State::Asking
                } else if t.limit.is_some_and(|until| until > desk.now) {
                    State::Waiting
                } else {
                    State::Idle
                },
                since: 0,
                question: t.question.clone(),
                limit: t.limit.map(|until| crate::Limit { until: Some(until) }),
                tail: t.text(),
                own: false,
            })
            .collect())
    }
}

struct Rig {
    pilot: Pilot,
    desk: Fake,
    events: Receiver<Event>,
    home: tempfile::TempDir,
}

const NONE: &str = "http://127.0.0.1:1/v1";

fn rig_with(desk: Desk, local: &str, habits: &[(&str, &str)]) -> Rig {
    let desk = Fake(Arc::new(Mutex::new(desk)));
    let home = tempfile::tempdir().expect("dir");
    start(desk, home, local, habits)
}

/// A pilot over a desk and a memory that may both have been used before.
fn start(desk: Fake, home: tempfile::TempDir, local: &str, habits: &[(&str, &str)]) -> Rig {
    let pace = Pace {
        tick: Duration::from_millis(20),
        quiet: Duration::from_millis(400),
        settle: Duration::from_millis(200),
        open: Duration::from_millis(300),
        ..Pace::default()
    };
    start_at(pace, desk, home, local, habits)
}

fn start_at(
    pace: Pace,
    desk: Fake,
    home: tempfile::TempDir,
    local: &str,
    habits: &[(&str, &str)],
) -> Rig {
    let path = home.path().join("memory/autopilot.db");
    let config = Config {
        local: local.into(),
        ..Config::default()
    };
    let habits: Vec<(String, String)> = habits
        .iter()
        .map(|(q, a)| (q.to_string(), a.to_string()))
        .collect();
    let theirs = desk.clone();
    let pilot = Pilot::paced(
        move || {
            let mut store = Store::open(&path, 30)?;
            for (question, answer) in &habits {
                for _ in 0..crate::memory::HABIT {
                    store.learn(question, "claude", "/home/z/work", answer, true)?;
                }
            }
            Ok(Parts {
                native: Box::new(theirs.clone()),
                watch: Box::new(theirs),
                store,
                brain: Brain::new(config)?,
                apps: vec![App {
                    name: "Notes".into(),
                    id: "notes".into(),
                }],
            })
        },
        pace,
    )
    .expect("start");
    let events = pilot.subscribe();
    Rig {
        pilot,
        desk,
        events,
        home,
    }
}

fn rig(desk: Desk) -> Rig {
    rig_with(desk, NONE, &[])
}

impl Rig {
    fn until<T>(&self, what: &str, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
        let end = Instant::now() + HUNG;
        let mut seen = Vec::new();
        while let Ok(event) = self
            .events
            .recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            if let Some(found) = pick(&event) {
                return found;
            }
            seen.push(event);
        }
        panic!("no {what} in {seen:?}");
    }

    fn proposed(&self) -> (Step, Verdict) {
        self.until("proposal", |e| match e {
            Event::Proposed { step, verdict, .. } => Some((step.clone(), verdict.clone())),
            _ => None,
        })
    }

    fn ran(&self) -> (u64, bool, String) {
        self.until("result", |e| match e {
            Event::Ran {
                step, ok, detail, ..
            } => Some((*step, *ok, detail.clone())),
            _ => None,
        })
    }

    fn said(&self) -> String {
        self.until("reply", |e| match e {
            Event::Reply { text, .. } => Some(text.clone()),
            _ => None,
        })
    }

    fn paused(&self, part: &str) {
        self.until(part, |e| match e {
            Event::Paused { reason } if reason.contains(part) => Some(()),
            _ => None,
        })
    }

    fn quiet(&self) {
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn with(tab: Tab) -> Desk {
    let mut d = desk();
    d.tabs.push(tab);
    d
}

fn keys(chord: &str) -> Act {
    Act::Keys {
        chord: chord.split('+').map(str::to_string).collect(),
    }
}

fn presses(ids: &[u64]) -> Vec<Act> {
    ids.iter().map(|&element| Act::Press { element }).collect()
}

#[test]
fn starts_in_manual_and_only_proposes() {
    let r = rig(desk());
    assert_eq!(r.pilot.mode(), Mode::Manual);
    r.pilot.ask("press 7");
    let (step, verdict) = r.proposed();
    assert!(matches!(verdict, Verdict::Hold { .. }));
    assert_eq!((step.risk, step.source.clone()), (Risk::Undo, Source::Rule));
    r.quiet();
    assert!(r.desk.sent().is_empty());
    assert_eq!(r.pilot.snapshot().pending.len(), 1);
    // Manual asks; the person's yes is a yes.
    r.pilot.answer(step.id, true, false);
    assert_eq!(r.ran(), (step.id, true, "done".into()));
    assert_eq!(r.desk.sent(), presses(&[8]));
}

#[test]
fn a_compound_request_is_planned_part_by_part() {
    let r = rig(desk());
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.ask("open hanzo.ai and add 2 and 2");
    assert!(r.ran().1);
    assert!(r.ran().1);
    let mut want = vec![Act::Open {
        target: "https://hanzo.ai".into(),
    }];
    want.extend(presses(&[3, 11, 3, 12]));
    assert_eq!(r.desk.sent(), want);
}

#[test]
fn cowork_holds_until_allowed_and_always_remembers_the_app() {
    let r = rig(desk());
    r.pilot.set_mode(Mode::Cowork);
    r.pilot.ask("press 7");
    let (step, verdict) = r.proposed();
    assert!(matches!(verdict, Verdict::Hold { .. }));
    r.quiet();
    assert!(r.desk.sent().is_empty());
    r.pilot.answer(step.id, true, true);
    assert_eq!(r.ran(), (step.id, true, "done".into()));
    r.pilot.ask("press 8");
    assert_eq!(r.proposed().1, Verdict::Run);
    assert!(r.ran().1);
    assert_eq!(r.desk.sent(), presses(&[8, 9]));
}

#[test]
fn a_step_held_when_the_mode_changes_is_not_done() {
    let r = rig(desk());
    let id = r.pilot.ask("open notes and add 2 and 2");
    assert!(matches!(r.proposed().1, Verdict::Hold { .. }));
    r.pilot.set_mode(Mode::Autopilot);
    r.goal(id, "done");
    let mut want = vec![Act::Open {
        target: "notes".into(),
    }];
    want.extend(presses(&[3, 11, 3, 12]));
    assert_eq!(r.desk.sent(), want);
}

#[test]
fn a_request_typed_in_the_prompt_is_about_the_window_behind_it() {
    let mut d = desk();
    d.prompt = true;
    let mut field = element(25, Role::Field, "Name");
    field.focused = true;
    d.elements.push(field);
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.ask("type hello");
    assert!(r.ran().1);
    // The prompt gives the keyboard back before the first letter.
    let hello = Act::Type {
        text: "hello".into(),
    };
    assert_eq!(r.desk.sent(), [Act::Focus { window: 1 }, hello]);
}

#[test]
fn an_act_that_changes_nothing_is_not_done() {
    let mut d = desk();
    d.deaf = true;
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.ask("add 2 and 2");
    let (_, ok, detail) = r.ran();
    assert!(!ok && detail.contains("nothing changed"), "{detail}");
    assert_eq!(
        r.desk.sent(),
        presses(&[3]),
        "nothing after the act that failed"
    );
}

#[test]
fn a_clear_with_nothing_to_clear_does_not_stop_the_sum() {
    let mut d = desk();
    d.elements.push(element(IDLE, Role::Button, "Clear"));
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.ask("add 2 and 2");
    assert!(r.ran().1);
    assert_eq!(r.desk.sent(), presses(&[IDLE, 3, 11, 3, 12]));
}

#[test]
fn stop_takes_effect_before_the_next_act() {
    let mut d = desk();
    d.slow = Duration::from_millis(100);
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.ask("add 1234 and 5678");
    let end = Instant::now() + HUNG;
    while r.desk.sent().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    r.pilot.stop();
    let count = r.desk.sent().len();
    assert_eq!(r.pilot.mode(), Mode::Autopilot);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(r.desk.sent().len(), count);
    assert!((1..10).contains(&count), "{count}");
}

#[test]
fn it_yields_to_the_person() {
    let mut d = desk();
    d.idle = Duration::ZERO;
    d.slow = Duration::from_millis(200);
    let r = rig(d);
    r.pilot.set_mode(Mode::Cowork);
    r.pilot.ask("add 1234 and 5678");
    let (step, _) = r.proposed();
    r.pilot.answer(step.id, true, false);
    r.paused("you took over");
    let sent = r.desk.sent().len();
    assert!((1..10).contains(&sent), "{sent}");
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(r.desk.sent().len(), sent, "waits for them in Cowork");
    assert_eq!(r.pilot.snapshot().pending.len(), 1);

    r.pilot.stop();
    r.pilot.set_mode(Mode::Autopilot);
    r.desk.desk().sent.clear();
    r.pilot.ask("add 1234 and 5678");
    r.paused("going on when you are done");
    let sent = r.desk.sent().len();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(r.desk.sent().len(), sent);
    r.desk.desk().idle = Duration::from_secs(3600);
    assert!(r.ran().1, "goes on after a quiet spell");
    assert_eq!(r.desk.sent().len(), 10);
}

#[test]
fn autopilot_answers_a_safe_prompt_from_habit_and_from_a_model() {
    let question = menu("ls -la");
    let r = rig_with(
        with(Tab::agent(50, question.clone())),
        NONE,
        &[(&question, "yes")],
    );
    r.pilot.set_mode(Mode::Autopilot);
    let (step, verdict) = r.proposed();
    assert_eq!((verdict, step.source), (Verdict::Run, Source::Habit));
    assert!(r.ran().1);
    assert_eq!(
        r.desk.sent(),
        vec![Act::Reach { element: 50 }, keys("enter")]
    );

    let stub = Stub::hanzod("zen7", json!({"answer": "yes"}));
    let r = rig_with(with(Tab::agent(50, question)), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    assert!(matches!(r.proposed().0.source, Source::Model { .. }));
    assert!(r.ran().1);
}

#[test]
fn a_final_prompt_waits_for_the_person_and_a_refusal_spreads() {
    let question = menu("rm -rf build");
    let mut d = with(Tab::agent(50, question.clone()));
    d.tabs.push(Tab::agent(51, format!("{question}\n  ")));
    let stub = Stub::hanzod("zen7", json!({"answer": "yes"}));
    let r = rig_with(d, &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let (step, verdict) = r.proposed();
    assert_eq!(step.risk, Risk::Final);
    assert!(matches!(verdict, Verdict::Hold { .. }));
    r.quiet();
    assert!(r.desk.sent().is_empty());
    // Both are proposed before either is answered. A second look at one keeps
    // its number, so the number from the event still names what is held.
    let other = r.proposed().0;
    let held = [step, other];
    let first = held
        .iter()
        .find(|s| s.terminal == Some(50))
        .map(|s| s.id)
        .expect("held");
    r.pilot.answer(first, false, false);
    assert!(!r.ran().1);
    // The other terminal asking for the same thing is now refused outright.
    r.pilot.set_mode(Mode::Cowork);
    r.pilot.set_mode(Mode::Autopilot);
    r.until("refusal", |e| match e {
        Event::Proposed {
            step,
            verdict: Verdict::Refuse { .. },
            ..
        } if step.terminal == Some(51) => Some(()),
        _ => None,
    });
    assert!(r.desk.sent().is_empty());
}

#[test]
fn allowing_a_held_prompt_runs_it_once() {
    let stub = Stub::hanzod("zen7", json!({"answer": "yes"}));
    let r = rig_with(with(Tab::agent(50, menu("rm -rf build"))), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let (step, _) = r.proposed();
    r.pilot.answer(step.id, true, true);
    assert!(r.ran().1);
    assert_eq!(
        r.desk.sent(),
        vec![Act::Reach { element: 50 }, keys("enter")]
    );
}

#[test]
fn a_question_that_changed_is_not_answered() {
    let question = menu("mkdir out");
    let r = rig_with(
        with(Tab::agent(50, question.clone())),
        NONE,
        &[(&question, "yes")],
    );
    r.pilot.set_mode(Mode::Cowork);
    let (step, _) = r.proposed();
    // It changes between the look and the person allowing.
    if let Some(tab) = r.desk.desk().tab(50) {
        tab.question = Some(menu("git push --force"));
    }
    r.pilot.answer(step.id, true, false);
    let gone = r.until("answer", |e| match e {
        Event::Ran {
            ok: false, detail, ..
        } => Some(detail.clone()),
        Event::Reply { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert!(
        gone.contains("changed") || gone.contains("no longer"),
        "{gone}"
    );
    r.quiet();
    assert!(!r.desk.sent().contains(&keys("enter")));
}

#[test]
fn a_change_during_the_step_stops_it() {
    let question = menu("ls -la");
    let r = rig(with(Tab::agent(50, question)));
    r.pilot.ask("answer claude with yes");
    let (step, _) = r.proposed();
    r.pilot.set_mode(Mode::Cowork);
    // It changes once the terminal is reached, before Enter.
    r.desk.desk().then = Some(menu("git push --force"));
    r.pilot.answer(step.id, true, false);
    r.until("a failure", |e| {
        matches!(e, Event::Ran { ok: false, .. }).then_some(())
    });
    assert!(
        !r.desk.sent().contains(&keys("enter")),
        "{:?}",
        r.desk.sent()
    );
}

#[test]
fn typed_text_is_read_back_before_enter() {
    let r = rig(with(Tab::shell(60)));
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.ask("run ls -la in terminal 1");
    let (_, ok, detail) = r.ran();
    assert!(ok, "{detail}");
    assert_eq!(
        r.desk.sent(),
        vec![
            Act::Reach { element: 60 },
            Act::Type {
                text: "ls -la".into()
            },
            keys("enter")
        ]
    );
}

#[test]
fn text_that_arrives_altered_is_cleared_and_reported() {
    let mut d = with(Tab::shell(60));
    d.mangle = true;
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.ask("run ls in terminal 1");
    let (_, ok, detail) = r.ran();
    assert!(
        !ok && detail.contains("Enter was not pressed") && detail.contains("cleared"),
        "{detail}"
    );
    assert_eq!(r.desk.sent().last(), Some(&keys("ctrl+u")));
    assert!(!r.desk.sent().contains(&keys("enter")));
}

#[test]
fn a_line_the_person_half_typed_is_never_run() {
    let mut tab = Tab::shell(60);
    tab.input = "rm -rf ".into();
    let r = rig(with(tab));
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.ask("run ls in terminal 1");
    let (_, ok, detail) = r.ran();
    assert!(!ok && detail.contains("already typed"), "{detail}");
    assert_eq!(r.desk.sent(), vec![Act::Reach { element: 60 }]);
}

#[test]
fn what_failed_is_not_repeated_and_a_terminal_is_not_flooded() {
    let r = rig(with(Tab::shell(60)));
    r.pilot.set_mode(Mode::Autopilot);
    for _ in 0..6 {
        r.pilot.ask("run ls in terminal 1");
        assert!(r.ran().1);
    }
    r.pilot.ask("run ls in terminal 1");
    r.paused("too many steps");
    assert_eq!(
        r.desk
            .sent()
            .iter()
            .filter(|a| **a == keys("enter"))
            .count(),
        6
    );
}

#[test]
fn without_a_model_rules_work_and_the_rest_says_so() {
    let r = rig(desk());
    r.pilot.ask("make everything nicer");
    let said = r.said();
    assert!(
        said.contains("This needs Zen") && said.contains("Built-in commands"),
        "{said}"
    );
    r.pilot.ask("what is each terminal doing");
    assert!(r.said().contains("No terminal"));
}

#[test]
fn reading_back() {
    assert!(empty_line("out\nz@h:~$ ", true) && !empty_line("z@h:~$ rm -rf ", true));
    assert!(empty_line("Continue? [y/N] ", false) && !empty_line("Continue? [y/N] y", false));
    let shell = |before: &str, after: &str| appeared(before, after, "ls", true);
    assert!(shell("z@h:~$ ", "z@h:~$ ls"));
    assert!(!shell("z@h:~$ rm ", "z@h:~$ rm ls"));
    assert!(!shell("z@h:~$ ", "z@h:~$ ls; rm x"));
    assert!(!shell("z@h:~$ ", "z@h:~$ ls\nmore"));
    assert!(!shell("out\nz@h:~$ ", "changed\nz@h:~$ ls"));
    assert!(appeared(
        "│ > Try \"fix the bug\" │",
        "│ > ls │",
        "ls",
        false
    ));
    assert!(!appeared("│ > │", "│ > half ls │", "ls", false));
    assert!(appeared(
        "Continue? [y/N] ",
        "Continue? [y/N] y",
        "y",
        false
    ));
}

#[test]
fn always_is_one_command_in_one_folder_and_can_be_taken_back() {
    let question = menu("cargo test");
    let mut d = with(Tab::agent(50, question.clone()));
    d.tabs.push(Tab::agent(51, menu("cargo build")));
    let stub = Stub::hanzod("zen7", json!({"answer": "yes"}));
    let r = rig_with(d, &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let held = |r: &Rig, terminal: u64| {
        let end = Instant::now() + HUNG;
        loop {
            let found = r
                .pilot
                .snapshot()
                .pending
                .into_iter()
                .find(|p| p.step.terminal == Some(terminal));
            if let Some(pending) = found {
                return pending;
            }
            assert!(Instant::now() < end, "nothing held for {terminal}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let first = held(&r, 50);
    let Some(Grant::Command { command, .. }) = first.grant.clone() else {
        panic!("no grant offered: {first:?}");
    };
    assert_eq!(command, "cargo test");
    r.pilot.answer(first.step.id, true, true);
    assert!(r.ran().1);
    assert_eq!(
        r.pilot.snapshot().grants,
        first.grant.clone().into_iter().collect::<Vec<_>>()
    );
    // Another command is still asked about.
    held(&r, 51);
    // The same question is new only once the pilot has seen it gone.
    let end = Instant::now() + HUNG;
    while r
        .pilot
        .snapshot()
        .terminals
        .iter()
        .any(|t| t.element == 50 && t.question.is_some())
    {
        assert!(Instant::now() < end, "the question stayed");
        std::thread::sleep(Duration::from_millis(10));
    }
    // The same command in the same folder runs.
    if let Some(tab) = r.desk.desk().tab(50) {
        tab.output = "again".into();
        tab.question = Some(question);
    }
    r.until("a run", |e| match e {
        Event::Proposed {
            step,
            verdict: Verdict::Run,
            ..
        } if step.terminal == Some(50) => Some(()),
        _ => None,
    });
    r.pilot.forget(first.grant.expect("grant"));
    assert!(r.pilot.snapshot().grants.is_empty());
}

#[test]
fn stop_ends_typing_between_two_characters() {
    let mut d = with(Tab::shell(60));
    d.slow = Duration::from_millis(30);
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot
        .ask("run echo abcdefghijklmnopqrstuvwxyz in terminal 1");
    let typed = |r: &Rig| {
        r.desk
            .sent()
            .iter()
            .find_map(|a| match a {
                Act::Type { text } => Some(text.len()),
                _ => None,
            })
            .unwrap_or(0)
    };
    let end = Instant::now() + HUNG;
    while typed(&r) < 3 {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    r.pilot.stop();
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "stop waited for the text"
    );
    let count = typed(&r);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(typed(&r), count);
    assert!(count < 31, "{count}");
    assert!(!r.desk.sent().contains(&keys("enter")));
}

#[test]
fn a_held_step_keeps_its_number_until_its_question_changes() {
    let question = menu("rm -rf build");
    let stub = Stub::hanzod("zen7", json!({"answer": "yes"}));
    let r = rig_with(with(Tab::agent(50, question)), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let first = r.proposed().0.id;
    // A change of mode looks at every question again.
    r.pilot.set_mode(Mode::Cowork);
    assert_eq!(r.proposed().0.id, first);
    if let Some(tab) = r.desk.desk().tab(50) {
        tab.question = Some(menu("rm -rf build > log"));
    }
    let next = r.proposed().0.id;
    assert_ne!(next, first);
    r.pilot.answer(first, true, false);
    assert!(r.said().contains("no longer waiting"));
    assert!(r.desk.sent().is_empty());
}

#[test]
fn a_redirect_is_not_the_cursor() {
    let asked = |q: &str| super::run::same(&Some(q.into()));
    assert_eq!(
        asked("Run?\n❯ 1. Yes\n  2. No"),
        asked("Run?\n  1. Yes\n❯ 2. No")
    );
    assert_ne!(asked("cat a x"), asked("cat a > x"));
    assert_ne!(asked("cat a\n> x"), asked("cat a\nx"));
}

#[test]
fn a_question_from_any_door_gets_words_and_nothing_else() {
    // A stand-in model that answers every question with a press.
    let stub = Stub::hanzod("zen7", json!({"id": "c1", "found": true, "x": 5, "y": 5}));
    let r = rig_with(desk(), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let doors = [
        Caller::Person,
        Caller::Agent {
            name: "mcp/box/p1".into(),
        },
        Caller::Agent {
            name: "cli/box/p2".into(),
        },
        Caller::Remote {
            person: "z".into(),
            device: "phone".into(),
        },
    ];
    // Each asks something else, so no answer is one remembered.
    for (i, door) in doors.into_iter().enumerate() {
        let asked = stub.chats().len();
        r.pilot.ask_by(
            door.clone(),
            format!("why is the total on page {i} so high?"),
        );
        r.until("a reply", |e| match e {
            Event::Proposed { step, .. } => panic!("{door:?} got a card: {step:?}"),
            Event::Reply { text, .. } => Some(text.clone()),
            _ => None,
        });
        assert!(stub.chats().len() > asked, "{door:?}: no model was asked");
        assert!(r.desk.sent().is_empty(), "{door:?}");
        assert!(r.pilot.snapshot().pending.is_empty(), "{door:?}");
    }
}

impl Rig {
    /// The goal once it is in `state`.
    fn goal(&self, id: u64, state: &str) -> serde_json::Value {
        self.until(state, |e| match e {
            Event::Goal { goal } if goal["id"] == id && goal["state"] == state => {
                Some(goal.clone())
            }
            _ => None,
        })
    }
}

/// Zen for long work: `review` says what comes next from the acts it was told
/// are done.
fn zen(review: impl Fn(&str) -> serde_json::Value + Send + 'static) -> Stub {
    Stub::on("127.0.0.1", move |r| {
        use crate::brain::stub::{chat, ok};
        if r.line.contains("/engine/status") {
            ok(json!({"active_models": [{"id": "zen7"}]}))
        } else if r.line.contains("/models") {
            ok(json!({"data": [{"id": "zen7", "loaded": true}]}))
        } else {
            let user = r.body["messages"][1]["content"]
                .as_str()
                .unwrap_or_default();
            let done = user.split_once("Acts done:\n").map_or("", |(_, rest)| rest);
            chat(review(done))
        }
    })
}

/// Zen's answer: presses of the controls of these names.
fn press(names: &[&str]) -> serde_json::Value {
    let steps: Vec<_> = names.iter().map(|name| json!({"press": name})).collect();
    json!({"at": "not there yet", "next": "act", "steps": steps})
}

fn wait(kind: &str, name: &str) -> serde_json::Value {
    json!({"at": "not there yet", "next": "wait", "until": {kind: name}})
}

fn finished() -> serde_json::Value {
    json!({"at": "nothing", "next": "done"})
}

fn parts(goal: &serde_json::Value) -> Vec<(String, String)> {
    goal["parts"]
        .as_array()
        .expect("parts")
        .iter()
        .map(|p| {
            let text = |k: &str| p[k].as_str().unwrap_or_default().to_string();
            (text("text"), text("state"))
        })
        .collect()
}

#[test]
fn a_goal_survives_a_restart_and_repeats_nothing() {
    let r = rig(desk());
    let id = r.pilot.ask("open notes and add 2 and 2");
    let (step, _) = r.proposed();
    r.pilot.answer(step.id, true, false);
    assert!(r.ran().1);
    // The second step is held when the process ends.
    r.proposed();
    let Rig {
        pilot, desk, home, ..
    } = r;
    drop(pilot);
    let r = start(desk, home, NONE, &[]);
    let (step, verdict) = loop {
        match r.pilot.snapshot().pending.first() {
            Some(p) => break (p.step.clone(), p.reason.clone()),
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert!(!verdict.is_empty());
    r.pilot.answer(step.id, true, false);
    let done = r.goal(id, "done");
    assert!(
        parts(&done).iter().all(|(_, state)| state == "done"),
        "{done}"
    );
    let mut want = vec![Act::Open {
        target: "notes".into(),
    }];
    want.extend(presses(&[3, 11, 3, 12]));
    assert_eq!(r.desk.sent(), want);
    // The record and its steps are still there to read.
    let (goal, log) = r.pilot.goal(id, 50).expect("read").expect("goal");
    assert_eq!(
        (goal.text.as_str(), goal.steps),
        ("open notes and add 2 and 2", 3)
    );
    assert!(log
        .iter()
        .any(|r| matches!(r.event, Event::Ran { ok: true, .. })));
    assert_eq!(r.pilot.ask("press 7"), id + 1);
}

#[test]
fn zen_writes_the_parts_and_what_comes_after_them() {
    let stub = zen(|done| {
        if done.is_empty() {
            press(&["7", "8"])
        } else if !done.contains("press 9") {
            press(&["9"])
        } else {
            finished()
        }
    });
    let r = rig_with(desk(), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("tidy the desk");
    let done = r.goal(id, "done");
    assert_eq!(
        parts(&done),
        [
            ("press 7".into(), "done".into()),
            ("press 8".into(), "done".into()),
            ("press 9".into(), "done".into())
        ]
    );
    assert_eq!(r.desk.sent(), presses(&[8, 9, 10]));
    // Asked at the start, and each time nothing is left to do.
    assert_eq!(stub.chats().len(), 3);
}

#[test]
fn other_controls_on_the_screen_are_planned_for_again() {
    let stub = zen(|done| {
        if done.is_empty() {
            press(&[MORE, "7"])
        } else if !done.contains("press 9") {
            press(&["9"])
        } else {
            finished()
        }
    });
    let mut d = desk();
    d.elements.push(element(OPENS, Role::Button, MORE));
    let r = rig_with(d, &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("tidy the desk");
    r.goal(id, "done");
    // The 7 was written before what "More" brings up was seen.
    assert_eq!(r.desk.sent(), presses(&[OPENS, 10]));
    let second = stub.chats()[1].body.to_string();
    assert!(
        second.contains("No longer shown after the last one: More"),
        "{second}"
    );
}

#[test]
fn an_act_that_changes_nothing_is_told_to_zen() {
    let stub = zen(|done| {
        if done.is_empty() {
            press(&["Clear"])
        } else if done.contains("nothing changed:\n- press Clear") && !done.contains("press 7") {
            press(&["7"])
        } else {
            finished()
        }
    });
    let mut d = desk();
    d.elements.push(element(IDLE, Role::Button, "Clear"));
    let r = rig_with(d, &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("tidy the desk");
    r.goal(id, "done");
    assert_eq!(r.desk.sent(), presses(&[IDLE, 8]));
}

#[test]
fn what_was_done_is_not_taken_back() {
    let stub = zen(|done| press(&[if done.is_empty() { "7" } else { "Undo" }]));
    let mut d = desk();
    d.elements.push(element(24, Role::Button, "Undo"));
    let r = rig_with(d, &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("tidy the desk");
    r.goal(id, "done");
    assert_eq!(r.desk.sent(), presses(&[8]));
}

#[test]
fn a_wait_for_what_is_not_there_is_over() {
    for (kind, name) in [("window", "control"), ("terminal", "cargo")] {
        let stub = zen(move |done| {
            if done.is_empty() {
                wait(kind, name)
            } else if !done.contains("press 7") {
                press(&["7"])
            } else {
                finished()
            }
        });
        let r = rig_with(desk(), &stub.url, &[]);
        r.pilot.set_mode(Mode::Autopilot);
        let id = r.pilot.ask("tidy the desk");
        r.goal(id, "done");
        assert_eq!(r.desk.sent(), presses(&[8]), "{kind}");
    }
}

#[test]
fn the_same_act_from_the_same_screen_asks_the_person() {
    let stub = zen(|done| {
        if done.contains("press 8") {
            wait("window", "desk")
        } else {
            press(&["7", "8"])
        }
    });
    let r = rig_with(desk(), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("tidy the shelf");
    let held = r.goal(id, "held");
    assert!(
        held["ask"]
            .as_str()
            .is_some_and(|ask| ask.contains("not there yet")),
        "{held}"
    );
    assert_eq!(r.desk.sent(), presses(&[8, 9]));
}

#[test]
fn what_only_the_person_knows_is_asked() {
    let stub = zen(|done| {
        if done.is_empty() {
            json!({"at": "Which shelf?", "next": "ask"})
        } else {
            finished()
        }
    });
    let r = rig_with(desk(), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("tidy the shelf");
    assert_eq!(r.goal(id, "held")["ask"], "Which shelf?");
    r.pilot.reply(id, "press 7");
    r.goal(id, "done");
    assert_eq!(r.desk.sent(), presses(&[8]));
}

#[test]
fn a_goal_waits_for_a_terminal_without_a_model() {
    let stub = zen(|done| {
        if done.is_empty() {
            wait("terminal", "cargo")
        } else if !done.contains("press 7") {
            press(&["7"])
        } else {
            finished()
        }
    });
    let mut tab = Tab::shell(70);
    tab.program = "cargo";
    tab.busy = true;
    let r = rig_with(with(tab), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("tidy up after the build");
    let waiting = r.until("wait", |e| match e {
        Event::Goal { goal } if !goal["wait"].is_null() => Some(goal.clone()),
        _ => None,
    });
    assert_eq!(
        (&waiting["state"], &waiting["wait"]["for"]),
        (&json!("waiting"), &json!("terminal"))
    );
    r.quiet();
    assert_eq!((stub.chats().len(), r.desk.sent().len()), (1, 0));
    {
        let mut desk = r.desk.desk();
        let tab = desk.tab(70).expect("tab");
        tab.busy = false;
        tab.output = format!("Finished\n{PROMPT}");
    }
    r.goal(id, "done");
    assert_eq!(r.desk.sent(), presses(&[8]));
    assert_eq!(stub.chats().len(), 3);
}

#[test]
fn a_held_goal_goes_on_with_the_answer() {
    let r = rig(desk());
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("press frobnicate");
    let held = r.goal(id, "held");
    assert!(held["ask"].is_string(), "{held}");
    r.pilot.reply(id, "press 7");
    r.goal(id, "done");
    assert_eq!(r.desk.sent().last(), Some(&Act::Press { element: 8 }));
}

#[test]
fn one_goal_is_stopped_and_the_other_goes_on() {
    let r = rig(desk());
    let first = r.pilot.ask("press 7");
    r.goal(first, "held");
    r.pilot.halt(first);
    r.goal(first, "stopped");
    assert!(r.pilot.snapshot().pending.is_empty());
    r.pilot.set_mode(Mode::Autopilot);
    let second = r.pilot.ask("press 8");
    r.goal(second, "done");
    assert_eq!(r.desk.sent(), presses(&[9]));
    let states: Vec<_> = r
        .pilot
        .goals(10)
        .expect("goals")
        .iter()
        .map(|g| g.id)
        .collect();
    assert_eq!(states, [second, first]);
}

#[test]
fn two_screen_goals_take_the_screen_one_after_the_other() {
    let r = rig(desk());
    r.pilot.set_mode(Mode::Autopilot);
    let first = r.pilot.ask("press 1 then press 2");
    let second = r.pilot.ask("press 3 then press 4");
    r.goal(first, "done");
    r.goal(second, "done");
    assert_eq!(r.desk.sent(), presses(&[2, 3, 4, 5]));
}

#[test]
fn two_goals_in_different_terminals_go_side_by_side() {
    let mut d = with(Tab::shell(60));
    d.tabs.push(Tab::shell(61));
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    let first = r
        .pilot
        .ask("run echo a in terminal 1 then run echo b in terminal 1");
    let second = r
        .pilot
        .ask("run echo c in terminal 2 then run echo d in terminal 2");
    r.goal(first, "done");
    r.goal(second, "done");
    let typed: Vec<String> = r
        .desk
        .sent()
        .into_iter()
        .filter_map(|a| match a {
            Act::Type { text } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(typed, ["echo a", "echo c", "echo b", "echo d"]);
}

#[test]
fn a_step_in_hand_when_the_process_ends_is_not_sent_again() {
    let mut d = desk();
    d.slow = Duration::from_millis(100);
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    let id = r.pilot.ask("press 1 then press 2 then press 3");
    assert!(r.ran().1);
    let Rig {
        pilot, desk, home, ..
    } = r;
    drop(pilot);
    let r = start(desk, home, NONE, &[]);
    let end = Instant::now() + HUNG;
    while r.pilot.goal(id, 1).expect("read").expect("goal").0.state != crate::brain::Status::Done {
        assert!(Instant::now() < end, "not done: {:?}", r.pilot.goal(id, 20));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(r.desk.sent(), presses(&[2, 3, 4]));
}

#[test]
fn a_models_word_is_not_taken_after_a_miss_or_a_refusal() {
    for off in [false, true] {
        let stub = zen(|_| finished());
        let mut d = desk();
        if off {
            for e in d.elements.iter_mut().filter(|e| e.name == "7") {
                e.enabled = false;
            }
        } else {
            d.deaf = true;
        }
        let r = rig_with(d, &stub.url, &[]);
        r.pilot.set_mode(Mode::Autopilot);
        let id = r.pilot.ask("press 7");
        // A refusal ends the goal; a miss is the person's turn.
        r.goal(id, if off { "failed" } else { "held" });
        assert!(!stub.chats().is_empty(), "off={off}");
    }
}

/// An agent at its limit's menu, the limit lifting at 2000.
fn limited(menu: &str) -> Tab {
    let mut tab = Tab::agent(70, menu.into());
    tab.output = "quota limit reached\n> ".into();
    tab.limit = Some(2_000);
    tab
}

const LIMIT_MENU: &str =
    "Quota limit reached\n❯ 1. Add AI credits\n  2. Switch model\n  3. Not now";

/// Several looks at the terminals.
fn looks() {
    std::thread::sleep(Duration::from_millis(300));
}

fn went_on(r: &Rig) -> bool {
    let typed = Act::Type {
        text: "continue".into(),
    };
    r.desk.sent().contains(&typed)
}

#[test]
fn a_limit_is_waited_out_and_the_agent_told_to_go_on() {
    let r = rig(with(limited(LIMIT_MENU)));
    r.pilot.set_mode(Mode::Autopilot);
    assert!(r.ran().1);
    assert_eq!(
        r.desk.sent(),
        [
            Act::Reach { element: 70 },
            keys("down"),
            keys("down"),
            keys("enter")
        ]
    );
    looks();
    assert!(!went_on(&r), "told before the limit lifted");
    r.desk.desk().now = 2_000;
    assert!(r.ran().1);
    assert!(went_on(&r));
    assert_eq!(r.desk.sent().last(), Some(&keys("enter")));
    let sent = r.desk.sent().len();
    looks();
    assert_eq!(r.desk.sent().len(), sent, "told once");
}

#[test]
fn a_person_typing_cancels_going_on() {
    let r = rig(with(limited(LIMIT_MENU)));
    r.pilot.set_mode(Mode::Autopilot);
    assert!(r.ran().1);
    looks();
    if let Some(tab) = r.desk.desk().tab(70) {
        tab.input = "no, stop".into();
    }
    looks();
    r.desk.desk().now = 2_000;
    looks();
    assert!(!went_on(&r));
}

#[test]
fn a_limit_menu_with_nothing_that_waits_is_left_to_the_person() {
    let menu = "Quota limit reached\n❯ 1. Add AI credits\n  2. Switch model";
    let r = rig(with(limited(menu)));
    r.pilot.set_mode(Mode::Autopilot);
    looks();
    assert!(r.desk.sent().is_empty());
}

#[test]
fn cowork_asks_before_waiting_and_manual_only_shows() {
    let r = rig(with(limited(LIMIT_MENU)));
    looks();
    assert!(r.pilot.snapshot().pending.is_empty());
    r.pilot.set_mode(Mode::Cowork);
    let (step, verdict) = r.proposed();
    assert!(matches!(verdict, Verdict::Hold { .. }), "{step:?}");
    assert!(r.desk.sent().is_empty());
}

/// A person who has just paused beside a model that has one thing to say.
fn paused_at(mode: Mode) -> (Rig, Stub) {
    let stub = Stub::hanzod(
        "zen7",
        json!({"answer": "Seven is all that is missing.", "request": "press 7"}),
    );
    (paused(desk(), &stub.url, mode), stub)
}

fn paused(mut desk: Desk, local: &str, mode: Mode) -> Rig {
    desk.idle = Duration::from_millis(50);
    let pace = Pace {
        tick: Duration::from_millis(20),
        quiet: Duration::from_millis(40),
        settle: Duration::from_millis(200),
        open: Duration::from_millis(300),
        look: Duration::from_millis(60),
        gap: Duration::from_millis(80),
    };
    let home = tempfile::tempdir().expect("dir");
    let rig = start_at(pace, Fake(Arc::new(Mutex::new(desk))), home, local, &[]);
    rig.pilot.set_mode(mode);
    rig
}

/// A person who has paused beside two terminals, the second at work.
fn beside(mode: Mode) -> Rig {
    let mut desk = with(Tab::shell(70));
    let mut busy = Tab::shell(80);
    busy.busy = true;
    desk.tabs.push(busy);
    let rig = paused(desk, NONE, mode);
    looks();
    rig
}

/// The second terminal's work ends `after` seconds, as `change` leaves it.
fn over(r: &Rig, after: u64, change: impl Fn(&mut Tab)) {
    let mut desk = r.desk.desk();
    desk.now += after;
    let tab = desk.tab(80).expect("the second terminal");
    tab.busy = false;
    change(tab);
}

impl Rig {
    fn hinted(&self) -> Hint {
        self.until("hint", |e| match e {
            Event::Hint { hint } => hint.clone(),
            _ => None,
        })
    }
}

#[test]
fn a_hint_taken_up_is_the_person_s_request() {
    for by_word in [false, true] {
        let (r, _stub) = paused_at(Mode::Cowork);
        let hint = r.hinted();
        assert_eq!(hint.text, "Seven is all that is missing.");
        assert_eq!(hint.request, "press 7");
        assert_eq!(r.pilot.snapshot().hint.as_ref(), Some(&hint));
        assert!(r.desk.sent().is_empty(), "nothing is done unasked");
        match by_word {
            true => drop(r.pilot.ask("yes")),
            false => r.pilot.answer(hint.id, true, false),
        }
        let (step, _) = r.proposed();
        assert_eq!(step.acts, presses(&[8]));
        assert_eq!(r.pilot.snapshot().hint, None);
    }
}

#[test]
fn a_hint_turned_down_is_gone_and_the_same_screen_brings_no_other() {
    let (r, stub) = paused_at(Mode::Cowork);
    r.hinted();
    r.pilot.ask("no");
    r.until("its end", |e| {
        matches!(e, Event::Hint { hint: None }).then_some(())
    });
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(stub.chats().len(), 1);
    assert!(r.desk.sent().is_empty());
}

#[test]
fn hanzo_looks_on_only_when_it_is_on() {
    let (r, stub) = paused_at(Mode::Manual);
    std::thread::sleep(Duration::from_millis(400));
    assert!(stub.lines().is_empty() && r.pilot.snapshot().hint.is_none());
}

#[test]
fn work_over_in_another_terminal_is_told_and_a_yes_goes_there() {
    let r = beside(Mode::Cowork);
    over(&r, 90, |_| {});
    let hint = r.hinted();
    assert_eq!(hint.text, "zsh (work) is done.");
    assert_eq!(hint.request, "switch to terminal 2");
    assert!(r.desk.sent().is_empty(), "nothing is done unasked");
    r.pilot.answer(hint.id, true, false);
    let (_, verdict) = r.proposed();
    assert_eq!(verdict, Verdict::Run);
    assert!(r.ran().1);
    assert_eq!(r.desk.sent(), vec![Act::Reach { element: 80 }]);
}

#[test]
fn a_question_in_another_terminal_is_told_however_soon_it_comes() {
    let r = beside(Mode::Cowork);
    over(&r, 2, |tab| tab.question = Some("Deploy now?".into()));
    assert_eq!(r.hinted().text, "zsh (work) is waiting for your answer.");
}

#[test]
fn a_question_asked_before_hanzo_came_is_told_once() {
    let mut desk = with(Tab::shell(70));
    let mut waiting = Tab::shell(80);
    waiting.question = Some("Deploy now?".into());
    desk.tabs.push(waiting);
    let r = paused(desk, NONE, Mode::Cowork);
    let hint = r.hinted();
    assert_eq!(hint.text, "zsh (work) is waiting for your answer.");
    r.pilot.answer(hint.id, false, false);
    looks();
    assert_eq!(r.pilot.snapshot().hint, None);
}

#[test]
fn work_soon_over_is_not_remarked_on() {
    let r = beside(Mode::Cowork);
    over(&r, 5, |_| {});
    looks();
    assert_eq!(r.pilot.snapshot().hint, None);
}

#[test]
fn whoever_is_in_the_terminal_is_not_told_its_work_is_over() {
    let r = beside(Mode::Cowork);
    r.desk.desk().front = Some(80);
    over(&r, 90, |_| {});
    looks();
    assert_eq!(r.pilot.snapshot().hint, None);
}

#[test]
fn work_taken_up_again_is_no_longer_over() {
    let r = beside(Mode::Manual);
    over(&r, 90, |_| {});
    looks();
    if let Some(tab) = r.desk.desk().tab(80) {
        tab.busy = true;
    }
    looks();
    r.pilot.set_mode(Mode::Cowork);
    looks();
    assert_eq!(r.pilot.snapshot().hint, None);
}

#[test]
fn this_is_what_was_under_the_pointer_as_it_was_said() {
    let mut d = desk();
    // Over the 7.
    d.pointer = (84, 14);
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.early("click");
    // Answered once the words so far have been taken in.
    r.pilot.goals(1).expect("goals");
    r.desk.desk().pointer = (94, 14);
    r.pilot.ask("click this");
    assert!(r.ran().1);
    assert!(
        matches!(
            r.desk.sent().as_slice(),
            [Act::Press { element: 8 }] | [Act::Click { x: 84, y: 14, .. }]
        ),
        "{:?}",
        r.desk.sent()
    );
}

#[test]
fn words_in_the_pixels_are_clicked_and_read_once_while_they_stay() {
    let mut d = desk();
    d.words = vec![hanzo_computer::Word {
        text: "Frobnicate".into(),
        rect: Rect {
            x: 100,
            y: 200,
            w: 80,
            h: 20,
        },
    }];
    let r = rig(d);
    r.pilot.ask("press Frobnicate");
    let (step, _) = r.proposed();
    assert_eq!(
        step.acts,
        vec![Act::Click {
            x: 140,
            y: 210,
            button: hanzo_computer::Button::Left,
            count: 1
        }]
    );
    let reads = r.desk.desk().reads;
    r.pilot.ask("press Frobnicate");
    r.proposed();
    assert_eq!(r.desk.desk().reads, reads, "the same pixels");
    r.desk.desk().pixel = 9;
    r.pilot.ask("press Frobnicate");
    r.proposed();
    assert!(r.desk.desk().reads > reads, "other pixels are read");
}

#[test]
fn words_for_a_password_field_are_not_kept() {
    let mut d = desk();
    let mut field = element(30, Role::Field, "");
    field.secret = true;
    field.focused = true;
    d.elements.push(field);
    let r = rig(d);
    for request in ["type hunter2 into the password field", "type hunter2"] {
        let id = r.pilot.ask(request);
        r.until("goal", |e| match e {
            Event::Goal { goal } if goal["id"] == id && goal["state"] != "waiting" => Some(()),
            _ => None,
        });
        let kept = r.pilot.goals(1).expect("goals").remove(0);
        let kept = serde_json::to_string(&kept).expect("json");
        assert!(!kept.contains("hunter2"), "{kept}");
    }
    assert!(r.desk.sent().is_empty());
}

#[test]
fn how_long_requests_took_is_told() {
    let mut d = desk();
    d.slow = Duration::from_millis(30);
    let r = rig(d);
    r.pilot.set_mode(Mode::Autopilot);
    assert_eq!(r.pilot.snapshot().timing, None);
    for request in ["press 7", "press 8"] {
        let id = r.pilot.ask(request);
        r.goal(id, "done");
    }
    let timing = r.pilot.snapshot().timing.expect("timed");
    for took in [timing.last, timing.median] {
        assert!(took.acting >= 30, "{timing:?}");
        assert!(
            took.total >= took.looking + took.deciding + took.acting,
            "{timing:?}"
        );
    }
}

#[test]
fn words_not_yet_final_do_nothing_and_leave_the_answer_ready() {
    let stub = Stub::hanzod("zen7", json!({"at": "", "next": "act", "steps": [{"press": "7"}]}));
    let r = rig_with(desk(), &stub.url, &[]);
    r.pilot.set_mode(Mode::Autopilot);
    r.pilot.early("please frobnicate");
    let end = Instant::now() + HUNG;
    while stub.chats().is_empty() {
        assert!(Instant::now() < end, "nothing was asked ahead");
        std::thread::yield_now();
    }
    assert!(r.desk.sent().is_empty());
    r.pilot.ask("please frobnicate");
    assert!(r.ran().1);
    assert_eq!(r.desk.sent()[..1], presses(&[8])[..]);
    let first: Vec<_> = stub
        .chats()
        .iter()
        .filter(|c| {
            let user = c.body["messages"][1]["content"].as_str().unwrap_or("");
            user.contains("Acts done:\n\n") || user.ends_with("Acts done:\n")
        })
        .cloned()
        .collect();
    assert_eq!(first.len(), 1, "the first decision was asked once");
}
