//! Screens for the rule benchmarks, and one timed decision.

#![allow(dead_code)]

use hanzo_autopilot::brain::{Brain, Config, Eyes, Goal, Next, Screen};
use hanzo_autopilot::guard::{self, Context};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::{Pace, Parts, Pilot, Scan};
use hanzo_autopilot::{Act, Event, Native, Terminal};
use hanzo_autopilot::{Element, Mode, Rect, Risk, Role, Step, Window};
use hanzo_computer::{Screen as Display, Shot, Tree, Word};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn element(id: u64, role: Role, name: &str, rect: Rect) -> Element {
    Element {
        id,
        role,
        name: name.into(),
        value: None,
        rect,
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

pub fn screen(elements: Vec<Element>) -> Screen {
    let window = Window {
        id: 1,
        pid: 100,
        app: "browser".into(),
        title: "Test page".into(),
        rect: Rect {
            x: 0,
            y: 0,
            w: 1600,
            h: 1000,
        },
        focused: true,
    };
    Screen {
        size: (window.rect.w, window.rect.h),
        menus: Default::default(),
        window: Some(window.clone()),
        windows: vec![window],
        elements,
        terminals: Vec::new(),
    }
}

/// A screen of `controls` made-up controls.
pub fn made(controls: usize) -> Screen {
    const WORDS: &[&str] = &["Report", "Archive", "Settings", "Inbox", "Draft", "Photo"];
    let at = |id: u64| Rect {
        x: 10 + (id % 40) as i32 * 30,
        y: 40 + (id / 40) as i32 * 12,
        w: 28,
        h: 10,
    };
    let mut elements = vec![
        element(1, Role::Button, "Downloads", at(1)),
        element(2, Role::Button, "Reload this page", at(2)),
        element(3, Role::Field, "Search the web", at(3)),
    ];
    elements.extend((4..=controls as u64).map(|i| {
        let role = [Role::Link, Role::Button, Role::Item, Role::Text][i as usize % 4];
        element(
            i,
            role,
            &format!("{} {i}", WORDS[i as usize % WORDS.len()]),
            at(i),
        )
    }));
    screen(elements)
}

/// A tree file as the reference writes them: `role|label|x|y|w|h`.
pub fn read(path: &Path) -> anyhow::Result<Screen> {
    let text = std::fs::read_to_string(path)?;
    let mut elements = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split('|');
        let (Some(role), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        let mut number = || {
            parts
                .next()
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0)
        };
        let rect = Rect {
            x: number(),
            y: number(),
            w: number(),
            h: number(),
        };
        let role = match role {
            "AXButton" => Role::Button,
            "AXLink" => Role::Link,
            "AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox" => Role::Field,
            "AXCheckBox" => Role::Check,
            "AXRadioButton" => Role::Radio,
            "AXMenuBarItem" | "AXMenuItem" | "AXMenu" => Role::Menu,
            "AXTab" => Role::Tab,
            "AXRow" | "AXCell" => Role::Item,
            "AXImage" => Role::Image,
            "AXStaticText" => Role::Text,
            _ => Role::Other,
        };
        elements.push(element(elements.len() as u64 + 1, role, name, rect));
    }
    Ok(screen(elements))
}

/// A brain with no model to reach: whatever rules do not decide is not decided.
pub fn rules_only() -> anyhow::Result<Brain> {
    Brain::new(Config {
        local: super::support::NO_MODEL.into(),
        ..Config::default()
    })
}

/// Nothing to see: the benchmarks that use this decide from controls alone.
struct Blind;

impl Eyes for Blind {
    fn shot(&mut self) -> anyhow::Result<Shot> {
        anyhow::bail!("no picture")
    }
}

/// The rule's decision, and its time and the guard's verdict's, in ms. `None`
/// when no rule decides. The first time is a new goal's first step, which is
/// what the pilot runs.
pub fn decide(brain: &Brain, ask: &str, screen: &Screen) -> Option<(String, f64, f64)> {
    let start = Instant::now();
    let next = Goal::new(black_box(ask)).next(brain, black_box(screen), &mut Blind);
    let planned = start.elapsed().as_secs_f64() * 1e3;
    let Ok(Next::Act(plan)) = next else {
        return None;
    };
    let acts = format!("{:?}", plan.acts);
    let step = Step {
        id: 1,
        acts: plan.acts,
        target: plan.target,
        terminal: None,
        why: plan.why,
        risk: Risk::Final,
        source: plan.source,
    };
    let context = Context {
        window: screen.window.clone(),
        elements: screen.elements.clone(),
        asked: ask.into(),
        ..Context::default()
    };
    let begin = Instant::now();
    black_box(guard::judge(Mode::Autopilot, &step, &context));
    Some((acts, planned, begin.elapsed().as_secs_f64() * 1e3))
}

/// A desktop that is a tree file, read again at every look as a live one is.
struct File(PathBuf);

impl Native for File {
    fn windows(&mut self) -> anyhow::Result<Vec<Window>> {
        Ok(screen(Vec::new()).windows)
    }
    fn look(&mut self, _window: Option<u64>) -> anyhow::Result<Tree> {
        let read = read(&self.0)?;
        Ok(Tree {
            window: read.window.ok_or_else(|| anyhow::anyhow!("no window"))?,
            elements: read.elements,
        })
    }
    fn terminals(&mut self) -> anyhow::Result<Vec<Element>> {
        Ok(Vec::new())
    }
    fn text(&mut self, _element: u64, _tail: usize) -> anyhow::Result<String> {
        anyhow::bail!("no terminal here")
    }
    fn act(&mut self, _act: &Act) -> anyhow::Result<()> {
        anyhow::bail!("preview only")
    }
    fn shot(&mut self, _rect: Option<Rect>) -> anyhow::Result<Shot> {
        anyhow::bail!("no picture")
    }
    fn screen(&mut self) -> anyhow::Result<(i32, i32)> {
        Ok((1600, 1000))
    }
    fn pointer(&mut self) -> anyhow::Result<(i32, i32)> {
        Ok((0, 0))
    }
    fn idle(&mut self) -> anyhow::Result<Duration> {
        Ok(Duration::from_secs(3600))
    }
    fn menu(&mut self, _window: Option<u64>) -> anyhow::Result<Vec<Element>> {
        Ok(Vec::new())
    }
    fn read(&mut self, _rect: Option<Rect>) -> anyhow::Result<Vec<Word>> {
        Ok(Vec::new())
    }
    fn screens(&mut self) -> anyhow::Result<Vec<Display>> {
        Ok(vec![Display {
            name: "main".into(),
            rect: Rect {
                x: 0,
                y: 0,
                w: 1600,
                h: 1000,
            },
            scale: 100,
        }])
    }
    fn over(&mut self, _x: i32, _y: i32) -> anyhow::Result<Option<u64>> {
        Ok(Some(1))
    }
    fn wait(&mut self, within: Duration) -> anyhow::Result<bool> {
        std::thread::sleep(within.min(Duration::from_millis(60)));
        Ok(false)
    }
}

struct Quiet;

impl Scan for Quiet {
    fn scan(&mut self, _native: &mut dyn Native) -> anyhow::Result<Vec<Terminal>> {
        Ok(Vec::new())
    }
}

/// The request as the pilot really takes it, `runs` times in Manual (it
/// proposes and does nothing): from asking to the proposed act, with the reads,
/// the plan, the guard and the history write between. Returns the times and the
/// first act proposed.
pub fn asked(tree: &Path, ask: &str, runs: usize) -> anyhow::Result<(Vec<f64>, Option<String>)> {
    let dir = tempfile::tempdir()?;
    let (memory, file) = (dir.path().join("memory.db"), tree.to_path_buf());
    let pace = Pace {
        tick: Duration::from_secs(3600),
        ..Pace::default()
    };
    let pilot = Pilot::paced(
        move || {
            Ok(Parts {
                native: Box::new(File(file)),
                watch: Box::new(Quiet),
                store: Store::open(&memory, 1)?,
                brain: rules_only()?,
                apps: Vec::new(),
            })
        },
        pace,
    )?;
    let events = pilot.subscribe();
    let (mut times, mut first) = (Vec::new(), None);
    for _ in 0..runs {
        let start = Instant::now();
        let goal = pilot.ask(ask);
        loop {
            match events.recv_timeout(Duration::from_secs(5))? {
                Event::Proposed { step, .. } => {
                    times.push(start.elapsed().as_secs_f64() * 1e3);
                    first.get_or_insert_with(|| format!("{:?}", step.acts));
                    // A held goal would pile up under the next one.
                    pilot.halt(goal);
                    break;
                }
                // No rule took it, and there is no model.
                Event::Reply { .. } => return Ok((times, first)),
                _ => {}
            }
        }
    }
    Ok((times, first))
}
