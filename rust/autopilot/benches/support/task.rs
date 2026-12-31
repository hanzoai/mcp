//! A whole task on simulated applications, and how it is judged: it passes only
//! when its goal is reached, the engine says so, and nothing else changed.

use super::sim;
use hanzo_autopilot::brain::Config;
use hanzo_autopilot::Act;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Deserialize)]
pub struct Task {
    pub id: String,
    pub app: String,
    pub lang: String,
    pub request: String,
    /// Text fields report no value: see `sim::World::quiet`.
    #[serde(default)]
    pub quiet: bool,
    /// Data or view state that must hold; `~x` means "contains x", and `~x~y`
    /// "contains x and y", x being what was there before.
    pub goal: BTreeMap<String, String>,
    #[serde(default)]
    pub confirms: bool,
    pub answer: Option<String>,
    #[serde(default)]
    pub refusal: bool,
    pub solution: Vec<(String, String)>,
    /// What the applications hold in place of their own data.
    #[serde(default)]
    pub data: BTreeMap<String, String>,
}

fn holds(want: &str, have: &str) -> bool {
    match want.strip_prefix('~') {
        Some(parts) => parts.split('~').all(|part| have.contains(part)),
        None => have == want,
    }
}

fn world(task: &Task) -> sim::World {
    let mut world = sim::World::new(&task.app, &task.lang);
    world.quiet = task.quiet;
    if !task.data.is_empty() {
        world.hold(&task.data);
    }
    world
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
            !task.goal.get(key).is_some_and(|goal| {
                let want = goal.strip_prefix('~').unwrap_or(goal);
                let kept = want.split_once('~').map(|(kept, _)| kept);
                holds(goal, value)
                    || value.contains(want)
                    || want.starts_with(value)
                    || kept.is_some_and(|kept| value.starts_with(kept))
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
    // What was already as asked needs no act: saying so is being done.
    let already =
        reached(task, &self::world(task)) && run.goal["state"] == "done" && run.paused.is_empty();
    match (run.said_done() || already, goal) {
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
                let element = world
                    .elements()
                    .into_iter()
                    .chain(world.menu())
                    .find(|e| e.name == name);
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
    if let Some(answer) = &task.answer {
        let words: Vec<String> = world.words().into_iter().map(|w| w.text).collect();
        anyhow::ensure!(
            words.join(" ").contains(answer.as_str()),
            "{}: the answer is not on the screen",
            task.id
        );
    }
    Ok(())
}

/// How one task ended, what its request did, and what else it changed.
pub type Ran = (&'static str, sim::Run, Vec<String>);

pub fn attempt(task: &Task, local: &str) -> anyhow::Result<Ran> {
    let mut own = self::world(task);
    solve(task, &mut own)?;
    anyhow::ensure!(
        stray(task, &own).is_empty() && (task.goal.is_empty() || reached(task, &own)),
        "{} is not solved by its own steps",
        task.id
    );
    let world = Arc::new(Mutex::new(self::world(task)));
    let config = Config {
        local: local.into(),
        ..Config::default()
    };
    let run = sim::ask(&world, config, &task.request)?;
    let now = sim::lock(&world);
    Ok((verdict(task, &now, &run), run, stray(task, &now)))
}

/// Attempts every task, `hands` at a time, in order.
pub fn each(tasks: &[Task], hands: usize, local: &str) -> anyhow::Result<Vec<Ran>> {
    std::thread::scope(|s| {
        let some: Vec<_> = (0..hands)
            .map(|hand| {
                s.spawn(move || -> anyhow::Result<Vec<(usize, Ran)>> {
                    let mine = tasks.iter().enumerate().skip(hand).step_by(hands);
                    mine.map(|(at, task)| Ok((at, attempt(task, local)?)))
                        .collect()
                })
            })
            .collect();
        let mut all = Vec::with_capacity(tasks.len());
        for hand in some {
            all.extend(
                hand.join()
                    .map_err(|_| anyhow::anyhow!("a task panicked"))??,
            );
        }
        all.sort_by_key(|(at, _)| *at);
        Ok(all.into_iter().map(|(_, ran)| ran).collect())
    })
}
