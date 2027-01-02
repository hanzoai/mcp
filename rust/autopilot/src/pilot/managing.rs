//! One line of the list, managed by its id, against a list that says what
//! reached it.

use super::manage::reply;
use super::*;
use crate::brain::Config;
use crate::memory::Store;
use crate::{Act, Element, Kind, Line, Rect, Role, State, Window};
use hanzo_computer::{Shot, Tree};
use serde_json::{json, Value};

const PANE: &str = "m-41-41";
const TAB: &str = "w-100-7";

#[derive(Default)]
struct Listed {
    /// The pane as last seen.
    pane: Option<Terminal>,
    /// The line takes no input.
    closed: bool,
    /// The program the pane turns to once something is pressed.
    becomes: Option<String>,
    /// The question it turns to once something is pressed.
    asks: Option<String>,
    pressed: Vec<Act>,
    finished: Vec<String>,
    begun: Vec<(String, String)>,
    /// What the window's terminal shows.
    text: String,
    acted: Vec<Act>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Listed>>);

impl Fake {
    fn listed(&self) -> MutexGuard<'_, Listed> {
        lock(&self.0)
    }
}

fn shell() -> Terminal {
    Terminal {
        element: 9,
        tty: Some("/dev/pts/9".into()),
        cwd: Some("/home/z/work".into()),
        program: "zsh".into(),
        agent: false,
        state: State::Idle,
        since: 0,
        question: None,
        limit: None,
        tail: "$ ".into(),
        own: false,
    }
}

fn asking(question: &str) -> Terminal {
    Terminal {
        program: "claude".into(),
        agent: true,
        state: State::Asking,
        question: Some(question.into()),
        tail: question.into(),
        ..shell()
    }
}

fn line(id: &str, t: &Terminal, send: bool) -> Line {
    Line {
        id: id.into(),
        kind: Kind::Tmux,
        program: t.program.clone(),
        agent: t.agent,
        folder: t.cwd.clone(),
        branch: None,
        state: t.state,
        since: 0,
        started: None,
        by: String::new(),
        question: t.question.clone(),
        limit: None,
        tail: t.tail.clone(),
        own: false,
        send,
        origin: None,
    }
}

fn window() -> Window {
    Window {
        id: 1,
        pid: 100,
        app: "gnome-terminal".into(),
        title: "user@workstation".into(),
        rect: Rect::default(),
        focused: true,
    }
}

fn element() -> Element {
    Element {
        id: 7,
        role: Role::Terminal,
        name: "zsh".into(),
        value: None,
        rect: Rect::default(),
        window: 1,
        pid: 100,
        enabled: true,
        focused: true,
        showing: true,
        secret: false,
        on: None,
        within: Vec::new(),
    }
}

impl Native for Fake {
    fn menu(&mut self, _: Option<u64>) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }
    fn read(&mut self, _: Option<Rect>) -> Result<Vec<hanzo_computer::Word>> {
        Ok(Vec::new())
    }
    fn screens(&mut self) -> Result<Vec<hanzo_computer::Screen>> {
        Ok(Vec::new())
    }
    fn over(&mut self, _: i32, _: i32) -> Result<Option<u64>> {
        Ok(None)
    }
    fn wait(&mut self, _: Duration) -> Result<bool> {
        Ok(true)
    }
    fn windows(&mut self) -> Result<Vec<Window>> {
        Ok(vec![window()])
    }
    fn look(&mut self, _: Option<u64>) -> Result<Tree> {
        Ok(Tree {
            window: window(),
            elements: Vec::new(),
        })
    }
    fn terminals(&mut self) -> Result<Vec<Element>> {
        Ok(vec![element()])
    }
    fn text(&mut self, _: u64, _: usize) -> Result<String> {
        Ok(self.listed().text.clone())
    }
    fn act(&mut self, act: &Act) -> Result<()> {
        self.listed().acted.push(act.clone());
        Ok(())
    }
    fn shot(&mut self, _: Option<Rect>) -> Result<Shot> {
        Err(anyhow!("unused"))
    }
    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok((1920, 1080))
    }
    fn pointer(&mut self) -> Result<(i32, i32)> {
        Ok((0, 0))
    }
    fn idle(&mut self) -> Result<Duration> {
        Ok(Duration::ZERO)
    }
}

impl Scan for Fake {
    fn scan(&mut self, _: &mut dyn Native) -> Result<Vec<Terminal>> {
        Ok(vec![Terminal {
            element: 7,
            ..shell()
        }])
    }
    fn lines(&mut self, _: &[Terminal]) -> Vec<Line> {
        let listed = self.listed();
        let tab = line(TAB, &shell(), true);
        let pane = listed.pane.as_ref().map(|t| line(PANE, t, !listed.closed));
        std::iter::once(tab).chain(pane).collect()
    }
    fn seen(&self, id: &str) -> Option<Terminal> {
        (id == PANE).then(|| self.listed().pane.clone()).flatten()
    }
    fn content(&mut self, id: &str, lines: usize) -> Result<String> {
        Ok(format!("{id} {lines}"))
    }
    fn press(&mut self, _: &str, act: &Act) -> Result<()> {
        let mut listed = self.listed();
        listed.pressed.push(act.clone());
        let (program, question) = (listed.becomes.clone(), listed.asks.clone());
        if let Some(pane) = &mut listed.pane {
            pane.program = program.unwrap_or_else(|| pane.program.clone());
            pane.question = question.or_else(|| pane.question.clone());
        }
        Ok(())
    }
    fn finish(&mut self, id: &str, _: &[Terminal]) -> Result<()> {
        self.listed().finished.push(id.into());
        Ok(())
    }
    fn begin(&mut self, folder: &str, program: &str) -> Result<String> {
        let begun = (folder.into(), program.into());
        self.listed().begun.push(begun);
        Ok("m-1-1".into())
    }
}

struct Rig {
    pilot: Pilot,
    fake: Fake,
    _home: tempfile::TempDir,
}

fn rig(listed: Listed) -> Rig {
    let fake = Fake(Arc::new(Mutex::new(listed)));
    let home = tempfile::tempdir().expect("dir");
    let path = home.path().join("autopilot.db");
    let theirs = fake.clone();
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: Box::new(theirs.clone()),
            watch: Box::new(theirs),
            store: Store::open(&path, 30)?,
            brain: Brain::new(Config {
                local: "http://127.0.0.1:1/v1".into(),
                ..Config::default()
            })?,
            apps: Vec::new(),
        })
    })
    .expect("start");
    Rig {
        pilot,
        fake,
        _home: home,
    }
}

fn with(pane: Terminal) -> Rig {
    rig(Listed {
        pane: Some(pane),
        ..Listed::default()
    })
}

fn agent() -> Caller {
    Caller::Agent {
        name: "cli/box/p1".into(),
    }
}

impl Rig {
    fn does(&self, by: Caller, action: &str, args: Value) -> Result<Value, String> {
        let request = Request::read(action, &args).map_err(|e| e.to_string())?;
        self.pilot.manage(by, request).map_err(|e| e.to_string())
    }

    fn pressed(&self) -> Vec<Act> {
        self.fake.listed().pressed.clone()
    }
}

fn keys(chord: &str) -> Act {
    Act::Keys {
        chord: vec![chord.into()],
    }
}

fn typed(text: &str) -> Act {
    Act::Type { text: text.into() }
}

#[test]
fn a_request_is_read_with_enter_unless_it_is_turned_off() {
    let send = |args: Value| Request::read("send", &args).ok();
    let want = |enter| {
        Some(Request::Send {
            id: "a".into(),
            text: "ls".into(),
            enter,
        })
    };
    assert_eq!(send(json!({"id": "a", "text": "ls"})), want(true));
    assert_eq!(
        send(json!({"id": "a", "text": "ls", "enter": "false"})),
        want(true)
    );
    assert_eq!(
        send(json!({"id": "a", "text": "ls", "enter": false})),
        want(false)
    );
    for (action, args) in [
        ("send", json!({"id": "a"})),
        ("stop", json!({})),
        ("stop", json!({"id": 7})),
        ("start", json!({"folder": "/srv"})),
        ("kill", json!({"id": "a"})),
    ] {
        assert!(Request::read(action, &args).is_err(), "{action} {args}");
    }
}

#[test]
fn a_numbered_choice_is_reached_with_the_arrows() {
    let menu = asking("Pick one\n  1. a\n❯ 2. b\n  3. c");
    for (answer, want) in [
        ("1", vec![keys("up"), keys("enter")]),
        ("2", vec![keys("enter")]),
        ("3", vec![keys("down"), keys("enter")]),
        ("later", vec![typed("later"), keys("enter")]),
    ] {
        assert_eq!(reply(&menu, answer).unwrap(), want, "{answer}");
    }
    for answer in ["0", "4", "a\nrm x", "\u{3}"] {
        assert!(reply(&menu, answer).is_err(), "{answer:?}");
    }
    let secret = asking("[sudo] password for z:");
    assert!(reply(&secret, "hunter2").is_err());
    assert!(reply(&shell(), "1").is_err());
}

#[test]
fn what_the_person_sends_to_a_pane_arrives_as_the_text_and_then_enter() {
    let r = with(shell());
    let sent = r.does(Caller::Person, "send", json!({"id": PANE, "text": "ls"}));
    assert_eq!(sent, Ok(json!({"sent": true})));
    assert_eq!(r.pressed(), [typed("ls"), keys("enter")]);
}

#[test]
fn what_cannot_be_undone_is_not_sent_to_a_pane_for_another_program() {
    let r = with(shell());
    r.pilot.set_mode(Mode::Autopilot);
    let args = json!({"id": PANE, "text": "rm -rf build"});
    let why = r.does(agent(), "send", args).unwrap_err();
    assert!(why.starts_with("not sent"), "{why}");
    assert!(r.pressed().is_empty());
}

#[test]
fn nothing_is_sent_to_a_password_prompt_or_a_line_that_takes_none() {
    let mut prompt = asking("[sudo] password for z:");
    prompt.program = "sudo".into();
    prompt.agent = false;
    let r = with(prompt);
    let args = json!({"id": PANE, "text": "hunter2"});
    let why = r.does(Caller::Person, "send", args.clone()).unwrap_err();
    assert!(why.starts_with("not sent"), "{why}");
    assert!(r.does(Caller::Person, "answer", args).is_err());
    assert!(r.pressed().is_empty());

    let r = rig(Listed {
        pane: Some(shell()),
        closed: true,
        ..Listed::default()
    });
    let args = json!({"id": PANE, "text": "ls"});
    let why = r.does(Caller::Person, "send", args).unwrap_err();
    assert!(why.contains("takes no input"), "{why}");
    let gone = json!({"id": "m-1-1", "text": "ls"});
    let why = r.does(Caller::Person, "send", gone).unwrap_err();
    assert!(why.contains("there is no `m-1-1`"), "{why}");
    assert!(r.pressed().is_empty());
}

#[test]
fn a_pane_that_starts_running_something_else_gets_no_enter() {
    let r = rig(Listed {
        pane: Some(shell()),
        becomes: Some("psql".into()),
        ..Listed::default()
    });
    let args = json!({"id": PANE, "text": "ls"});
    let why = r.does(Caller::Person, "send", args).unwrap_err();
    assert!(why.contains("runs something else"), "{why}");
    assert_eq!(r.pressed(), [typed("ls")]);
}

#[test]
fn an_answer_goes_only_to_the_question_it_was_given_for() {
    let question = "Pick one\n❯ 1. Keep\n  2. Drop";
    let r = rig(Listed {
        pane: Some(asking(question)),
        asks: Some("Delete everything?\n❯ 1. Yes\n  2. No".into()),
        ..Listed::default()
    });
    let stale = json!({"id": PANE, "text": "2", "question": "Pick another\n❯ 1. Keep"});
    let why = r.does(Caller::Person, "answer", stale).unwrap_err();
    assert!(why.contains("the question changed"), "{why}");
    assert!(r.pressed().is_empty());
    // It changes after the first key, so Enter is not pressed.
    let args = json!({"id": PANE, "text": "2", "question": question});
    let why = r.does(Caller::Person, "answer", args).unwrap_err();
    assert!(why.contains("the question changed"), "{why}");
    assert_eq!(r.pressed(), [keys("down")]);
    let idle = json!({"id": TAB, "text": "y"});
    let why = r.does(Caller::Person, "answer", idle).unwrap_err();
    assert!(why.contains("not asking"), "{why}");
}

#[test]
fn only_the_person_stops_an_agent_and_starts_one_outside_autopilot() {
    let r = with(shell());
    r.pilot.set_mode(Mode::Autopilot);
    let id = json!({"id": PANE});
    let why = r.does(agent(), "stop", id.clone()).unwrap_err();
    assert!(why.contains("only the person stops"), "{why}");
    assert!(r.fake.listed().finished.is_empty());
    assert!(r.does(Caller::Person, "stop", id).is_ok());
    assert_eq!(r.fake.listed().finished, [PANE]);

    let new = json!({"folder": "/srv", "program": "claude"});
    assert!(r.does(agent(), "start", new.clone()).is_ok());
    r.pilot.set_mode(Mode::Cowork);
    assert!(r.does(agent(), "start", new.clone()).is_err());
    assert!(r.does(Caller::Person, "start", new).is_ok());
    assert_eq!(r.fake.listed().begun.len(), 2);
}

#[test]
fn reading_a_line_gives_its_last_lines_without_secrets() {
    let key = format!("sk-{}", "A1b2C3d4E5f6G7h8I9j0");
    let r = rig(Listed {
        pane: Some(shell()),
        text: format!("one\nexport K={key}\nlast\n\n\n"),
        ..Listed::default()
    });
    let read = |args: Value| r.does(agent(), "read", args).unwrap()["text"].clone();
    assert_eq!(
        read(json!({"id": TAB, "lines": 2})),
        "export K=[REDACTED]\nlast"
    );
    for (lines, asked) in [(json!(0), 1), (json!(1_000_000), 2000), (Value::Null, 100)] {
        let text = read(json!({"id": PANE, "lines": lines}));
        assert_eq!(text, format!("{PANE} {asked}"));
    }
}

#[test]
fn a_window_s_step_from_another_program_is_held_for_the_person() {
    let r = rig(Listed {
        text: "$ ".into(),
        ..Listed::default()
    });
    let args = json!({"id": TAB, "text": "rm -rf build"});
    let held = r.does(agent(), "send", args).unwrap();
    assert!(held["held"].is_u64(), "{held}");
    assert_eq!(r.pilot.snapshot().pending.len(), 1);
    assert!(r.fake.listed().acted.is_empty());
}
