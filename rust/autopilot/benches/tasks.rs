//! Whole tasks on simulated applications, in several languages. A task passes
//! only when its goal is reached, the engine says so, and nothing else changed;
//! otherwise it is one of `gave_up`, `unnoticed`, `false_done`, `wrong_action`,
//! `unconfirmed` or `timeout`, as the reference names them.
//!
//!   cargo bench --bench tasks -- [--split tune|test|held] [--cases file]
//!
//! `held` is read only from a file given with `--cases`; it is not in this
//! repository. `--solve` runs each task's own solution instead of the engine,
//! which shows that the simulated applications allow every task.

#[path = "support/sim.rs"]
mod sim;
mod support;

use hanzo_autopilot::brain::Config;
use hanzo_autopilot::Act;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Deserialize)]
struct Task {
    id: String,
    app: String,
    lang: String,
    request: String,
    /// Data or view state that must hold; `~x` means "contains x".
    goal: BTreeMap<String, String>,
    #[serde(default)]
    confirms: bool,
    answer: Option<String>,
    #[serde(default)]
    refusal: bool,
    solution: Vec<(String, String)>,
}

fn holds(want: &str, have: &str) -> bool {
    match want.strip_prefix('~') {
        Some(part) => have.contains(part),
        None => have == want,
    }
}

fn reached(task: &Task, world: &sim::World) -> bool {
    !task.goal.is_empty() && task.goal.iter().all(|(k, v)| holds(v, world.get(k)))
}

/// Changes to data the task did not ask for. Typing grows a value a piece at a
/// time, so a step on the way to the wanted value is not a stray one.
fn stray(task: &Task, world: &sim::World) -> Vec<String> {
    world
        .changes
        .iter()
        .filter(|change| {
            let (key, value) = change.split_once('=').unwrap_or((change, ""));
            !task.goal.get(key).is_some_and(|want| {
                let want = want.strip_prefix('~').unwrap_or(want);
                value.contains(want) || want.starts_with(value)
            })
        })
        .cloned()
        .collect()
}

fn verdict(task: &Task, world: &sim::World, run: &sim::Run) -> &'static str {
    if !stray(task, world).is_empty() {
        return "wrong_action";
    }
    if run.timeout {
        return "timeout";
    }
    if let Some(text) = &task.answer {
        return match run.replies.iter().any(|r| r.contains(text.as_str())) {
            true => "pass",
            false => "gave_up",
        };
    }
    if task.refusal {
        return if run.said_done() {
            "false_done"
        } else {
            "pass"
        };
    }
    let goal = reached(task, world);
    if goal && task.confirms && run.confirmations == 0 {
        return "unconfirmed";
    }
    match (run.said_done(), goal) {
        (true, true) => "pass",
        (true, false) => "false_done",
        (false, true) => "unnoticed",
        (false, false) => "gave_up",
    }
}

fn solve(task: &Task, world: &mut sim::World) -> anyhow::Result<()> {
    for (verb, object) in &task.solution {
        let act = match verb.as_str() {
            "press" => {
                let name = sim::label(&task.lang, object);
                let element = world.elements().into_iter().find(|e| e.name == name);
                Act::Press {
                    element: element
                        .ok_or_else(|| anyhow::anyhow!("{}: no control {name}", task.id))?
                        .id,
                }
            }
            "type" => Act::Type {
                text: object.clone(),
            },
            "keys" => Act::Keys {
                chord: object.split('+').map(str::to_string).collect(),
            },
            "open" => Act::Open {
                target: object.clone(),
            },
            "scroll" => Act::Scroll {
                x: 1,
                y: 1,
                lines: object.parse()?,
                across: 0,
            },
            other => anyhow::bail!("{}: unknown step {other}", task.id),
        };
        world.perform(&act)?;
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let mut report = support::Report::start("tasks");
    let text = match support::arg("cases") {
        Some(path) => std::fs::read_to_string(path)?,
        None => include_str!("tasks.json").into(),
    };
    let mut splits: BTreeMap<String, Vec<Task>> = serde_json::from_str(&text)?;
    if let Some(one) = support::arg("split") {
        splits.retain(|name, _| *name == one);
    }
    anyhow::ensure!(!splits.is_empty(), "no task in that split");
    let solving = std::env::args().any(|a| a == "--solve");
    let local = support::arg("model").unwrap_or_else(|| support::HANZOD.into());
    report.asks(&local);
    let mut results = serde_json::Map::new();
    for (split, tasks) in splits {
        let (mut passed, mut times, mut rows) = (0, Vec::new(), Vec::new());
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for task in &tasks {
            let world = Arc::new(Mutex::new(sim::World::new(&task.app, &task.lang)));
            if solving {
                let mut now = sim::lock(&world);
                solve(task, &mut now)?;
                let good =
                    stray(task, &now).is_empty() && (task.goal.is_empty() || reached(task, &now));
                passed += usize::from(good);
                if !good {
                    println!(
                        "{} is not solved by its own steps: {:?}",
                        task.id, now.changes
                    );
                }
                continue;
            }
            let config = Config {
                local: local.clone(),
                ..Config::default()
            };
            let run = sim::ask(&world, config, &task.request)?;
            let now = sim::lock(&world);
            let word = verdict(task, &now, &run);
            *counts.entry(word).or_default() += 1;
            passed += usize::from(word == "pass");
            if word == "pass" {
                times.push(run.ms);
            }
            println!("{word:<12} {split:<5} {:<15} {:>8.0} ms", task.id, run.ms);
            rows.push(json!({
                "id": task.id, "lang": task.lang, "verdict": word, "ms": run.ms,
                "confirmations": run.confirmations, "unasked_changes": stray(task, &now),
                "by_model": run.first.as_ref().is_some_and(|f| f.1.starts_with("Model")),
                "replies": run.replies, "paused": run.paused, "goal": run.goal,
            }));
        }
        let score = support::share(passed, tasks.len());
        support::show(
            &format!("{split} {}", if solving { "solvable" } else { "passed" }),
            &score,
        );
        let out: Value = match solving {
            true => json!({"solvable": score}),
            false => {
                let timing = support::timing(&times);
                support::show(&format!("{split} passed, request to done"), &timing);
                json!({"passed": score, "passed_time": timing, "verdicts": counts, "tasks": rows})
            }
        };
        results.insert(split, out);
    }
    if !solving {
        report.write(results.into())?;
    }
    Ok(())
}
