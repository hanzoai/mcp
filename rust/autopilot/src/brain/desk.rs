//! A simulated desk for tables of cases: controls, installed applications and a
//! look, and what the rules make of a request in one short line. No model is
//! asked: a request no rule covers says so.

use super::*;
use hanzo_computer::Shot;
use std::sync::Arc;

pub(super) fn control(id: u64, role: Role, name: &str) -> Element {
    Element {
        id,
        role,
        name: name.into(),
        value: None,
        rect: Rect {
            x: 20 + (id % 8) as i32 * 110,
            y: 60 + (id / 8) as i32 * 30,
            w: 90,
            h: 22,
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

/// Buttons with these names, numbered from one.
pub(super) fn buttons(names: &[&str]) -> Vec<Element> {
    (1..)
        .zip(names)
        .map(|(id, name)| control(id, Role::Button, name))
        .collect()
}

pub(super) fn window(id: u64, app: &str, title: &str) -> Window {
    Window {
        id,
        pid: 99 + id as u32,
        app: app.into(),
        title: title.into(),
        rect: Rect {
            x: 0,
            y: 0,
            w: 1000,
            h: 800,
        },
        focused: id == 1,
    }
}

pub(super) fn screen(app: &str, elements: Vec<Element>) -> Screen {
    Screen {
        window: Some(window(1, app, app)),
        windows: vec![window(1, app, app)],
        elements,
        terminals: Vec::new(),
        size: (1920, 1080),
        menus: Menus::default(),
    }
}

/// A look with whatever a case gives it.
#[derive(Default)]
pub(super) struct Look {
    pub pointer: Option<(i32, i32)>,
    pub words: Vec<Word>,
    pub menu: Vec<Element>,
    /// Times the words on the screen were asked for.
    pub reads: usize,
    /// Times the menus were asked for.
    pub menus: usize,
}

impl Eyes for Look {
    fn shot(&mut self) -> Result<Shot> {
        Ok(Shot {
            w: 100,
            h: 80,
            rgba: vec![255; 32_000],
        })
    }
    fn words(&mut self) -> Result<Vec<Word>> {
        self.reads += 1;
        Ok(self.words.clone())
    }
    fn menu(&mut self) -> Result<Vec<Element>> {
        self.menus += 1;
        Ok(self.menu.clone())
    }
    fn pointer(&mut self) -> Option<(i32, i32)> {
        self.pointer
    }
}

pub(super) struct Desk {
    pub brain: Brain,
    pub screen: Screen,
    pub look: Look,
    apps: tempfile::TempDir,
}

/// Applications every desk has installed.
const APPS: &[&str] = &[
    "Calculator",
    "Calendar",
    "Chrome",
    "Firefox",
    "Mail",
    "Maps",
    "Notes",
    "Safari",
    "Slack",
    "Terminal",
];

impl Desk {
    pub fn new(app: &str, elements: Vec<Element>) -> Desk {
        Desk::of(screen(app, elements))
    }

    pub fn of(screen: Screen) -> Desk {
        let nowhere = "http://127.0.0.1:1/v1";
        let brain = Brain::new(Config {
            local: nowhere.into(),
            remote: nowhere.into(),
            cloud: false,
            token: Arc::new(|_| None),
        })
        .expect("brain");
        let mut desk = Desk {
            brain,
            screen,
            look: Look::default(),
            apps: tempfile::tempdir().expect("dir"),
        };
        desk.install(APPS);
        desk
    }

    /// Makes these applications installed too: each a bundle, which every
    /// system's index reads by its file name.
    pub fn install(&mut self, names: &[&str]) {
        for name in names {
            std::fs::create_dir_all(self.apps.path().join(format!("{name}.app"))).expect("bundle");
        }
        *held(&self.brain.apps) = Some(apps::Apps::new(vec![self.apps.path().to_path_buf()]));
    }

    /// Makes these the only applications installed.
    pub fn only(mut self, names: &[&str]) -> Desk {
        self.apps = tempfile::tempdir().expect("dir");
        self.install(names);
        self
    }

    /// Installs an application described by a desktop entry.
    pub fn entry(&mut self, file: &str, lines: &str) {
        std::fs::write(
            self.apps.path().join(format!("{file}.desktop")),
            format!("[Desktop Entry]\nType=Application\n{lines}\n"),
        )
        .expect("write");
        self.install(&[]);
    }

    /// The installed applications a name said in this language means.
    pub fn found(&self, said: &str, language: &str) -> Vec<String> {
        let at = ["en", "zh", "fr", "ko", "pl", "es"]
            .iter()
            .position(|l| *l == language)
            .expect("language");
        let want = find::name(said, at);
        let mut apps = held(&self.brain.apps);
        let apps = apps.as_mut().expect("apps");
        apps.find(&want).into_iter().map(|a| a.name).collect()
    }

    /// Gives the desk a model on this machine that always answers `content`.
    pub fn model(&mut self, content: serde_json::Value) -> stub::Stub {
        let stub = stub::Stub::hanzod("zen7", content);
        let apps = held(&self.brain.apps).take();
        self.brain = Brain::new(Config {
            local: stub.url.clone(),
            remote: "http://127.0.0.1:1/v1".into(),
            cloud: false,
            token: Arc::new(|_| None),
        })
        .expect("brain");
        *held(&self.brain.apps) = apps;
        stub
    }

    /// What one part comes to, a model asked when no rule covers it.
    pub fn think(&mut self, part: &str) -> String {
        match self.brain.think(part, &self.screen, &mut self.look) {
            Ok(Thought::Say(text)) => format!("say {text}"),
            Ok(Thought::Ask(text)) => format!("ask {text}"),
            Ok(Thought::Act(plan)) => {
                let acts: Vec<String> = plan.acts.iter().map(|a| self.act(a)).collect();
                acts.join(", ")
            }
            Err(why) => format!("error {why}"),
        }
    }

    /// Forgets what was done before.
    pub fn fresh(&mut self) {
        *held(&self.brain.past) = Default::default();
    }

    /// Every part of a request, each decided on this look.
    pub fn say(&mut self, request: &str) -> String {
        let parts: Vec<String> = split(request).iter().map(|p| self.part(p)).collect();
        parts.join(" / ")
    }

    fn part(&mut self, part: &str) -> String {
        let (out, _, _) = self.brain.decide(part, &self.screen, &mut self.look);
        match out {
            rules::Out::Act { plan, then } => {
                let acts: Vec<String> = plan.acts.iter().map(|a| self.act(a)).collect();
                let acts = acts.join(", ");
                match then {
                    // The same request, read again where it can be done.
                    Some(then) if then == part => acts,
                    Some(then) => format!("{acts}; then {then}"),
                    None => acts,
                }
            }
            rules::Out::Say(text) | rules::Out::No(text) | rules::Out::Lost(text) => {
                format!("say {text}")
            }
            rules::Out::Ask(text) => format!("ask {text}"),
            rules::Out::Twins(plan, _) => {
                let acts: Vec<String> = plan.acts.iter().map(|a| self.act(a)).collect();
                acts.join(", ")
            }
            rules::Out::Missing(name) => format!("missing {}", name.bare),
            rules::Out::Unknown { question: true } => "question".into(),
            rules::Out::Unknown { question: false } => "model".into(),
        }
    }

    fn name(&self, id: u64) -> String {
        self.screen
            .elements
            .iter()
            .chain(&self.look.menu)
            .find(|e| e.id == id)
            .filter(|e| !e.name.is_empty())
            .map_or_else(|| format!("#{id}"), |e| e.name.clone())
    }

    fn at(&self, x: i32, y: i32) -> String {
        self.screen
            .elements
            .iter()
            .find(|e| e.rect.center() == (x, y))
            .map_or_else(|| format!("{x},{y}"), |e| e.name.clone())
    }

    fn act(&self, act: &Act) -> String {
        match act {
            Act::Press { element } => format!("press {}", self.name(*element)),
            Act::Reach { element } => format!("reach {}", self.name(*element)),
            Act::Type { text } => format!("type {text}"),
            Act::Keys { chord } => format!("keys {}", chord.join("+")),
            Act::Scroll { lines, .. } => format!("scroll {lines}"),
            // Launchers differ in how they case a name.
            Act::Open { target } => format!("open {}", target.to_lowercase()),
            Act::Move { x, y } => format!("point {}", self.at(*x, *y)),
            Act::Click { x, y, .. } => format!("click {}", self.at(*x, *y)),
            Act::Focus { window } => format!("focus {window}"),
            Act::Set { element, value } => format!("set {} to {value}", self.name(*element)),
            other => format!("{other:?}"),
        }
    }

    /// Each row is a request and what is decided for it, each on a desk that
    /// remembers nothing. `-` is anything but an act; `say`, `ask` and
    /// `missing` match how the line begins; `@name` is this system's keys for a
    /// shortcut.
    pub fn check(&mut self, rows: &[(&str, &str)]) {
        let mut wrong = Vec::new();
        for (request, expected) in rows {
            self.fresh();
            let got = self.say(request);
            if !matches(&got, &here(expected)) {
                wrong.push(format!("{request:?}: wanted {expected:?}, got {got:?}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }
}

/// Whether a line decides nothing to do.
pub(super) fn idle(line: &str) -> bool {
    line.split(" / ").all(|part| {
        // Nothing at all: the request was taken back.
        part.is_empty()
            || ["say ", "ask ", "missing ", "model", "question"]
                .iter()
                .any(|p| part.starts_with(p))
    })
}

fn matches(got: &str, expected: &str) -> bool {
    match expected {
        "-" => idle(got),
        e if ["say", "ask", "missing"].iter().any(|p| e.starts_with(p)) => got.starts_with(e),
        e => got == e,
    }
}

/// An expectation with each `@name` written as this system's keys; a shortcut
/// the system does not have is declined in words.
pub(super) fn here(expected: &str) -> String {
    let Some(at) = expected.find('@') else {
        return expected.to_string();
    };
    let name: String = expected[at + 1..]
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    match lang::chord(&name, false) {
        Some(chord) => {
            here(&expected.replace(&format!("@{name}"), &format!("keys {}", chord.join("+"))))
        }
        None => "say".into(),
    }
}
