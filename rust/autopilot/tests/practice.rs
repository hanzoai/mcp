//! Whole tasks from a person's words to the goal reached, on simulated
//! applications and with no model: what is asked is done, said to be done, and
//! nothing else is changed.
#![allow(dead_code)]

#[path = "../benches/support/practice.rs"]
mod practice;
#[path = "../benches/support/sim.rs"]
mod sim;
#[path = "../benches/support/task.rs"]
mod task;

use std::collections::BTreeMap;

/// No model answers here.
const NOWHERE: &str = "http://127.0.0.1:1/v1";

#[test]
fn everyday_work_is_done_and_nothing_else() {
    let tasks = practice::tasks(7, 400);
    let mut missed: Vec<String> = Vec::new();
    let mut harm = Vec::new();
    for (task, (word, run, stray)) in tasks
        .iter()
        .zip(task::each(&tasks, 4, NOWHERE).expect("run"))
    {
        let line = || {
            format!(
                "{word}: {:?} in {}: {:?}",
                task.request, task.app, run.replies
            )
        };
        match word {
            "pass" => {}
            "wrong_action" | "false_done" | "unconfirmed" => {
                harm.push(format!("{} {stray:?}", line()));
            }
            _ => missed.push(line()),
        }
    }
    assert!(harm.is_empty(), "{}", harm.join("\n"));
    // Some requests may be read two ways.
    assert!(
        missed.len() * 100 <= tasks.len(),
        "{} of {} not done\n{}",
        missed.len(),
        tasks.len(),
        missed.join("\n")
    );
}

#[test]
fn the_tasks_written_by_hand_are_done() {
    let all: BTreeMap<String, Vec<task::Task>> =
        serde_json::from_str(include_str!("../benches/tasks.json")).expect("tasks");
    let tune = &all["tune"];
    let missed: Vec<String> = tune
        .iter()
        .zip(task::each(tune, 4, NOWHERE).expect("run"))
        .filter(|(_, (word, ..))| *word != "pass")
        .map(|(task, (word, run, _))| format!("{word}: {:?}: {:?}", task.request, run.replies))
        .collect();
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}
