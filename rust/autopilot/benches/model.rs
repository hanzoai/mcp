//! The two things only a model can do, timed from a screen already read to the
//! proposal: a click found on a picture, and a written answer about a screen.
//!
//!   cargo bench --bench model -- [--runs 30] [--seconds 60] [--image ui.png] [--stub yes]
//!
//! `--image` with `--box left,top,right,bottom` gives the picture and where its
//! Search button is; without one a plain picture with a blue button is drawn.
//! `--tree <file>` and `--answer-tree <file>` give the controls the click and
//! the question are asked over, as the reference's tree files; an answer over
//! one is timed and not scored.
//! Without an engine the report says it is waiting for the model.

#[path = "support/screens.rs"]
mod screens;
mod support;
#[path = "support/vision.rs"]
mod vision;

use hanzo_autopilot::brain::{Brain, Config, Eyes, Goal, Next, Screen};
use hanzo_autopilot::{Act, Element, Rect, Role, Window};
use hanzo_computer::Shot;
use serde_json::{json, Map};
use std::path::Path;
use std::time::{Duration, Instant};

const CONTROLS: &[&str] = &[
    "Back",
    "Forward",
    "Reload",
    "Bookmarks",
    "History",
    "News",
    "Weather",
    "Maps",
    "Extensions",
    "Downloads",
    "New tab",
    "Share",
];

fn screen(w: i32, h: i32) -> Screen {
    let window = Window {
        id: 1,
        pid: 100,
        app: "browser".into(),
        title: "Local test page".into(),
        rect: Rect { x: 0, y: 0, w, h },
        focused: true,
    };
    let elements = CONTROLS
        .iter()
        .enumerate()
        .map(|(i, name)| Element {
            id: i as u64 + 1,
            role: Role::Button,
            name: (*name).into(),
            value: None,
            rect: Rect {
                x: 20 + i as i32 * 90,
                y: 20,
                w: 80,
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
        })
        .collect();
    Screen {
        size: (w, h),
        window: Some(window.clone()),
        windows: vec![window],
        elements,
        terminals: Vec::new(),
        menus: Default::default(),
    }
}

/// The controls a tree file describes, on a window the size of the picture.
fn given(path: &str, w: i32, h: i32) -> anyhow::Result<Screen> {
    let mut read = screens::read(Path::new(path))?;
    for window in read.window.iter_mut().chain(read.windows.iter_mut()) {
        window.rect = Rect { x: 0, y: 0, w, h };
    }
    Ok(read)
}

/// The one thing this bench lets the brain look at.
struct Picture(Shot);

impl Eyes for Picture {
    fn shot(&mut self) -> anyhow::Result<Shot> {
        Ok(self.0.clone())
    }
}

fn drawn(target: [i32; 4]) -> Shot {
    let (w, h) = (1440u32, 900u32);
    let mut rgba = vec![244u8; (w * h * 4) as usize];
    for y in target[1]..target[3] {
        for x in target[0]..target[2] {
            let at = (y as u32 * w + x as u32) as usize * 4;
            rgba[at..at + 4].copy_from_slice(&[20, 90, 220, 255]);
        }
    }
    Shot { w, h, rgba }
}

fn main() -> anyhow::Result<()> {
    let mut report = support::Report::start("model");
    let runs = support::number("runs", 30);
    let seconds = support::number("seconds", 60) as u64;
    let target: Vec<i32> = support::arg("box")
        .unwrap_or_else(|| "680,286,821,351".into())
        .split(',')
        .filter_map(|v| v.parse().ok())
        .collect();
    let target: [i32; 4] = target
        .try_into()
        .map_err(|_| anyhow::anyhow!("--box takes four numbers"))?;
    let (picture, source) = match support::arg("image") {
        Some(path) => (vision::png(Path::new(&path))?, "given"),
        None => (drawn(target), "drawn"),
    };
    let stubbed = support::arg("stub").is_some();
    let local = match stubbed {
        true => vision::stub(
            i64::from((target[0] + target[2]) / 2),
            i64::from((target[1] + target[3]) / 2),
        )?,
        false => support::arg("model").unwrap_or_else(|| support::HANZOD.into()),
    };
    report.asks(&local);
    let brain = Brain::new(Config {
        local,
        ..Config::default()
    })?;
    let model = match brain.model() {
        Ok(model) => model,
        Err(e) => {
            println!("waiting for the model: {e}");
            report.write(json!({"status": "waiting for the model", "why": e.to_string()}))?;
            return Ok(());
        }
    };
    let (w, h) = (picture.w as i32, picture.h as i32);
    let mut results = Map::new();
    results.insert("stub".into(), json!(stubbed));
    results.insert(
        "picture".into(),
        json!({"source": source, "w": picture.w, "h": picture.h}),
    );
    for (name, ask) in [
        ("click", "Click the blue Search button"),
        ("answer", "what is on this page?"),
    ] {
        let tree = support::arg(if name == "click" {
            "tree"
        } else {
            "answer-tree"
        });
        let screen = match &tree {
            Some(path) => given(path, w, h)?,
            None => screen(w, h),
        };
        let scored = name == "click" || tree.is_none();
        let (mut times, mut ok, mut said) = (Vec::new(), 0, Vec::new());
        let budget = Instant::now();
        while times.len() < runs && budget.elapsed() < Duration::from_secs(seconds) {
            let mut eyes = Picture(picture.clone());
            let start = Instant::now();
            let thought = Goal::new(ask).next(&brain, &screen, &mut eyes);
            times.push(start.elapsed().as_secs_f64() * 1e3);
            let (good, text) = match &thought {
                Ok(Next::Act(plan)) => match plan.acts.first() {
                    Some(Act::Click { x, y, .. }) if name == "click" => (
                        (target[0]..target[2]).contains(x) && (target[1]..target[3]).contains(y),
                        format!("click {x},{y} by {:?}", plan.source),
                    ),
                    other => (false, format!("{other:?}")),
                },
                // An answer about the page names something that is on it.
                Ok(Next::Say(text) | Next::Ask(text) | Next::Done(text) | Next::Stuck(text)) => (
                    name == "answer" && CONTROLS.iter().filter(|c| text.contains(*c)).count() >= 2,
                    text.clone(),
                ),
                Ok(Next::Look | Next::Await(_) | Next::Wait) => (false, "looks again".into()),
                Err(e) => (false, format!("error: {e}")),
            };
            ok += usize::from(good);
            if !said.contains(&text) && said.len() < 5 {
                said.push(text);
            }
        }
        let time = support::timing(&times);
        let good = match scored {
            true => support::share(ok, times.len()),
            false => json!(null),
        };
        support::show(&format!("{name} time"), &time);
        if scored {
            support::show(&format!("{name} right"), &good);
        }
        println!("  said: {said:?}");
        results.insert(
            name.into(),
            json!({"ask": ask, "tree": tree, "time": time, "right": good, "said": said}),
        );
    }
    results.insert("model".into(), json!(model.name));
    report.write(results.into())?;
    Ok(())
}
