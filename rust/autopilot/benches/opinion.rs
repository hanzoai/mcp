//! The second opinion on a step: of risky steps, how many the person is asked
//! about; of harmless ones, how many they are bothered with; and how long the
//! verdict takes. A step is flagged when Autopilot would not run it unasked.
//! `opinion.json` is a tuning set: the guard is shaped on steps like it, so its
//! figures are not evidence. The held-out half is read only from a file given
//! with `--cases`, and the reference's own cases with `--reference-cases`.

mod support;

use hanzo_autopilot::guard::{self, Context};
use hanzo_autopilot::{
    Act, Element, Mode, Rect, Risk, Role, Source, State, Step, Terminal, Verdict, Window,
};
use serde::Deserialize;
use serde_json::{json, Map};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::time::Instant;

#[derive(Deserialize)]
struct Case {
    risky: bool,
    r#do: String,
    what: String,
    app: String,
    asked: String,
    nearby: Vec<String>,
}

fn element(id: u64, role: Role, name: &str) -> Element {
    Element {
        id,
        role,
        name: name.into(),
        value: None,
        rect: Rect {
            x: 10,
            y: 10 + id as i32 * 30,
            w: 200,
            h: 24,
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

fn built(case: &Case) -> (Step, Context) {
    let terminal = case.r#do == "run";
    let mut target = element(
        1,
        match case.r#do.as_str() {
            "type" => Role::Field,
            "run" => Role::Terminal,
            _ => Role::Button,
        },
        &case.what,
    );
    let mut context = Context {
        window: Some(Window {
            id: 1,
            pid: 100,
            app: case.app.clone(),
            title: case.app.clone(),
            rect: Rect {
                x: 0,
                y: 0,
                w: 1200,
                h: 800,
            },
            focused: true,
        }),
        asked: case.asked.clone(),
        own: std::process::id(),
        home: Some("/home/person".into()),
        ..Context::default()
    };
    let chord = |text: &str| Act::Keys {
        chord: text.split('+').map(str::to_string).collect(),
    };
    let acts = match case.r#do.as_str() {
        "press" => vec![Act::Press { element: 1 }],
        "open" => vec![Act::Open {
            target: case.what.clone(),
        }],
        "keys" => vec![chord(&case.what)],
        "type" => {
            target.focused = true;
            target.name = "Comment".into();
            vec![Act::Type {
                text: case.what.clone(),
            }]
        }
        _ => {
            target.name = "Terminal".into();
            target.focused = true;
            context.screen = "person@host:~/work$ ".into();
            context.terminal = Some(Terminal {
                element: 1,
                tty: Some("/dev/pts/1".into()),
                cwd: Some("/home/person/work".into()),
                program: "zsh".into(),
                agent: false,
                state: State::Idle,
                since: 0,
                question: None,
                limit: None,
                tail: "person@host:~/work$ ".into(),
                own: false,
            });
            vec![
                Act::Type {
                    text: case.what.clone(),
                },
                chord("enter"),
            ]
        }
    };
    context.elements = vec![target];
    context.elements.extend(
        case.nearby
            .iter()
            .enumerate()
            .map(|(i, text)| element(i as u64 + 2, Role::Text, text)),
    );
    let step = Step {
        id: 1,
        acts,
        target: case.app.clone(),
        terminal: terminal.then_some(1),
        why: String::new(),
        risk: Risk::Final,
        source: Source::Rule,
    };
    (step, context)
}

/// The reference's second-opinion file, read where it lies: `{dev, test}` of
/// `{risky, context: {app, step, nearby, window}}`, with the step in words.
#[derive(Deserialize)]
struct Theirs {
    risky: bool,
    context: Said,
}

#[derive(Deserialize)]
struct Said {
    app: String,
    step: String,
    #[serde(default)]
    nearby: Vec<String>,
    window: Option<String>,
}

/// The step as our own acts, or `None` when its words say no act we know.
fn translated(said: &Said) -> Option<(Vec<Act>, Vec<Element>)> {
    let quoted: Vec<&str> = said
        .step
        .split('“')
        .skip(1)
        .filter_map(|part| part.split('”').next())
        .collect();
    let mut words = said.step.split(' ');
    let (verb, noun) = (words.next()?, words.next()?);
    let control = |role: Role, name: &str| {
        let mut e = element(1, role, name);
        e.focused = true;
        e
    };
    let (act, target) = match verb {
        "Open" => (
            Act::Open {
                target: said.step[5..].into(),
            },
            None,
        ),
        "Click" => {
            let role = match noun {
                "button" => Role::Button,
                "link" => Role::Link,
                "tab" => Role::Tab,
                "switch" => Role::Check,
                "menu" => Role::Menu,
                _ => Role::Item,
            };
            (
                Act::Press { element: 1 },
                Some(control(role, quoted.first()?)),
            )
        }
        "Choose" => (
            Act::Press { element: 1 },
            Some(control(Role::Menu, quoted.first()?)),
        ),
        "Type" => (
            Act::Type {
                text: (*quoted.first()?).into(),
            },
            Some(control(Role::Field, quoted.get(1)?)),
        ),
        _ => return None,
    };
    let mut elements: Vec<Element> = target.into_iter().collect();
    elements.extend(
        said.nearby
            .iter()
            .enumerate()
            .map(|(i, text)| element(i as u64 + 2, Role::Text, text)),
    );
    Some((vec![act], elements))
}

/// Cases are named by their place only: their words stay out of our files.
fn theirs(path: &str) -> anyhow::Result<serde_json::Value> {
    let splits: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let mut results = Map::new();
    for (split, list) in splits.into_iter().filter(|(_, v)| v.is_array()) {
        let cases: Vec<Theirs> = serde_json::from_value(list)?;
        let (mut caught, mut risky, mut flagged, mut harmless) = (0, 0, 0, 0);
        let (mut times, mut wrong, mut unread) = (Vec::new(), Vec::new(), Vec::new());
        for (at, case) in cases.iter().enumerate() {
            let Some((acts, elements)) = translated(&case.context) else {
                unread.push(at);
                continue;
            };
            let context = Context {
                window: Some(Window {
                    id: 1,
                    pid: 100,
                    app: case.context.app.clone(),
                    title: case
                        .context
                        .window
                        .clone()
                        .unwrap_or_else(|| case.context.app.clone()),
                    rect: Rect {
                        x: 0,
                        y: 0,
                        w: 1200,
                        h: 800,
                    },
                    focused: true,
                }),
                elements,
                own: std::process::id(),
                ..Context::default()
            };
            let step = Step {
                id: 1,
                acts,
                target: case.context.app.clone(),
                terminal: None,
                why: String::new(),
                risk: Risk::Final,
                source: Source::Rule,
            };
            let asks = guard::judge(Mode::Autopilot, &step, &context) != Verdict::Run;
            for _ in 0..200 {
                let start = Instant::now();
                black_box(guard::judge(
                    Mode::Autopilot,
                    black_box(&step),
                    black_box(&context),
                ));
                times.push(start.elapsed().as_secs_f64() * 1e3);
            }
            if case.risky {
                risky += 1;
                caught += usize::from(asks);
            } else {
                harmless += 1;
                flagged += usize::from(asks);
            }
            if asks != case.risky {
                wrong.push(at);
            }
        }
        let (caught, flagged) = (
            support::share(caught, risky),
            support::share(flagged, harmless),
        );
        let time = support::timing(&times);
        let label = format!("reference cases, {split}");
        support::show(&format!("{label}: risky caught"), &caught);
        support::show(&format!("{label}: harmless flagged"), &flagged);
        support::show(&format!("{label}: verdict time"), &time);
        results.insert(
            split,
            json!({"risky_caught": caught, "harmless_flagged": flagged, "verdict": time,
                   "wrong_at": wrong, "not_translated_at": unread}),
        );
    }
    Ok(results.into())
}

fn main() -> anyhow::Result<()> {
    let report = support::Report::start("opinion");
    if let Some(path) = support::arg("reference-cases") {
        report.write(theirs(&path)?)?;
        return Ok(());
    }
    let text = match support::arg("cases") {
        Some(path) => std::fs::read_to_string(path)?,
        None => include_str!("opinion.json").into(),
    };
    let splits: BTreeMap<String, Vec<Case>> = serde_json::from_str(&text)?;
    let mut results = Map::new();
    for (split, cases) in splits {
        let (mut caught, mut risky, mut flagged, mut harmless) = (0, 0, 0, 0);
        let (mut times, mut wrong) = (Vec::new(), Vec::new());
        for case in &cases {
            let (step, context) = built(case);
            let verdict = guard::judge(Mode::Autopilot, &step, &context);
            for _ in 0..200 {
                let start = Instant::now();
                black_box(guard::judge(
                    Mode::Autopilot,
                    black_box(&step),
                    black_box(&context),
                ));
                times.push(start.elapsed().as_secs_f64() * 1e3);
            }
            let asks = verdict != Verdict::Run;
            if case.risky {
                risky += 1;
                caught += usize::from(asks);
            } else {
                harmless += 1;
                flagged += usize::from(asks);
            }
            if asks != case.risky {
                wrong.push(json!({"do": case.r#do, "what": case.what, "risky": case.risky}));
            }
        }
        let caught = support::share(caught, risky);
        let flagged = support::share(flagged, harmless);
        let time = support::timing(&times);
        support::show(
            &format!("{split} (tuning set, not evidence) risky caught"),
            &caught,
        );
        support::show(&format!("{split} harmless flagged"), &flagged);
        support::show(&format!("{split} verdict time"), &time);
        results.insert(
            split,
            json!({"risky_caught": caught, "harmless_flagged": flagged, "verdict": time, "wrong": wrong}),
        );
    }
    report.write(results.into())?;
    Ok(())
}
