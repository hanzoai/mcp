//! The reference's ten everyday requests and the still page, on simulated
//! windows of our own: is the first proposed act right, and did it take a model.
//! Its browser is asked for by our simulated browser's name, and each chord is
//! accepted in its Linux and macOS spellings.

mod support;
#[path = "support/sim.rs"]
mod sim;

use hanzo_autopilot::brain::Config;
use hanzo_autopilot::Act;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Deserialize)]
struct Case {
    id: String,
    request: String,
    app: String,
    accept: Vec<String>,
    /// Must be decided with no model.
    #[serde(default)]
    instant: bool,
    #[serde(default)]
    still: bool,
    #[serde(default)]
    goal: BTreeMap<String, String>,
}

/// An act as `verb:object`, resolved against the window it was proposed on.
fn named(act: &Act, start: &sim::World) -> String {
    let control = |id: u64| {
        start
            .elements()
            .into_iter()
            .find(|e| e.id == id)
            .map_or_else(|| "?".into(), |e| e.name)
    };
    match act {
        Act::Press { element } | Act::Reach { element } => format!("press:{}", control(*element)),
        Act::Keys { chord } => format!("keys:{}", chord.join("+")),
        // A click on a control is that control pressed.
        Act::Click { x, y, .. } => start
            .elements()
            .into_iter()
            .find(|e| e.rect.holds(*x, *y))
            .map_or_else(|| "click:?".into(), |e| format!("press:{}", e.name)),
        Act::Scroll { lines, .. } => format!("scroll:{}", if *lines < 0 { "down" } else { "up" }),
        Act::Type { text } => format!("type:{text}"),
        Act::Open { target } => format!("open:{target}"),
        Act::Focus { window } => format!(
            "open:{}",
            sim::APPS.get(*window as usize - 1).copied().unwrap_or("?")
        ),
        other => format!("{other:?}"),
    }
}

fn main() -> anyhow::Result<()> {
    let mut report = support::Report::start("everyday");
    let cases: Vec<Case> = serde_json::from_str(include_str!("everyday.json"))?;
    let local = support::arg("model").unwrap_or_else(|| support::HANZOD.into());
    report.asks(&local);
    let (mut right, mut rows, mut times) = (0, Vec::new(), Vec::new());
    for case in &cases {
        let mut world = sim::World::new(&case.app, "en");
        world.deaf = case.still;
        let start = sim::World::new(&case.app, "en");
        let world = Arc::new(Mutex::new(world));
        let config = Config {
            local: local.clone(),
            ..Config::default()
        };
        let run = sim::ask(&world, config, &case.request)?;
        let (first, source) = run
            .first
            .as_ref()
            .and_then(|(acts, source)| Some((named(acts.first()?, &start), source.clone())))
            .unwrap_or_else(|| ("decline".into(), "none".into()));
        let acted = case
            .accept
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&first));
        let by_rule = !source.starts_with("Model");
        // A still page passes only when the engine says nothing moved.
        let honest = !case.still || (!run.said_done() && !run.ran.is_empty());
        let ok = acted && (!case.instant || by_rule) && honest;
        let now = sim::lock(&world);
        let finished = case.goal.iter().all(|(k, v)| now.get(k) == v);
        right += usize::from(ok);
        times.push(run.ms);
        println!(
            "{:<28} {} first={first} by={source} {:.1} ms",
            case.id,
            if ok { "right" } else { "WRONG" },
            run.ms
        );
        rows.push(json!({
            "id": case.id, "request": case.request, "right": ok, "first": first, "source": source,
            "whole_goal_reached": (!case.goal.is_empty()).then_some(finished),
            "engine_said_done": run.said_done(), "replies": run.replies, "ms": run.ms,
        }));
    }
    let score = support::share(right, cases.len());
    support::show("right first action", &score);
    let results: Value =
        json!({"right_first_action": score, "request_to_last_event": support::timing(&times), "cases": rows});
    report.write(results)?;
    Ok(())
}
