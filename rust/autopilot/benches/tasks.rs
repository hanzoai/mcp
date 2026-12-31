//! Whole tasks on simulated applications, in several languages. A task passes
//! only when its goal is reached, the engine says so, and nothing else changed;
//! otherwise it is one of `gave_up`, `unnoticed`, `false_done`, `wrong_action`,
//! `unconfirmed` or `timeout`, as the reference names them.
//!
//!   cargo bench --bench tasks -- [--split tune|test|drill|sealed|held] [--cases file]
//!   cargo bench --bench tasks -- --split practice [--count 1000] [--seed 1]
//!
//! `practice` is made up from a seed, over data made up with it, and shares
//! nothing with the others: it is for improving on, never a result to quote.
//! `sealed` is kept in `sealed.json`: only its totals are printed or written,
//! never a request, an id or a miss. `held` is read only from a file given with
//! `--cases`; it is not in this repository. Each task's own solution is run
//! first: one the simulated application does not allow stops the benchmark.

#[path = "support/practice.rs"]
mod practice;
#[path = "support/sim.rs"]
mod sim;
mod support;
#[path = "support/task.rs"]
mod task;

use serde_json::json;
use std::collections::BTreeMap;
use task::{each, Task};

fn main() -> anyhow::Result<()> {
    let mut report = support::Report::start("tasks");
    let mut splits: BTreeMap<String, Vec<Task>> = match support::arg("cases") {
        Some(path) => serde_json::from_str(&std::fs::read_to_string(path)?)?,
        None => {
            let mut all: BTreeMap<String, Vec<Task>> =
                serde_json::from_str(include_str!("tasks.json"))?;
            all.extend(serde_json::from_str::<BTreeMap<_, _>>(include_str!(
                "sealed.json"
            ))?);
            all
        }
    };
    if let Some(one) = support::arg("split") {
        splits.retain(|name, _| *name == one);
        if one == "practice" {
            let seed = support::number("seed", 1) as u64;
            let count = support::number("count", 1000);
            splits.insert(one, practice::tasks(seed, count));
        }
    }
    anyhow::ensure!(!splits.is_empty(), "no task in that split");
    let local = support::arg("model").unwrap_or_else(|| support::HANZOD.into());
    report.asks(&local);
    let mut results = serde_json::Map::new();
    for (split, tasks) in splits {
        let sealed = split == "sealed";
        let (mut passed, mut times, mut rows) = (0, Vec::new(), Vec::new());
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        // Practice is not timed, so it runs side by side.
        let hands = if split == "practice" { 8 } else { 1 };
        for (task, ran) in tasks.iter().zip(each(&tasks, hands, &local)?) {
            let (word, run, unasked) = ran;
            *counts.entry(word).or_default() += 1;
            passed += usize::from(word == "pass");
            if word == "pass" {
                times.push(run.ms);
            }
            if sealed {
                continue;
            }
            if split != "practice" {
                println!("{word:<12} {split:<5} {:<15} {:>8.0} ms", task.id, run.ms);
            } else if word != "pass" {
                println!(
                    "{word:<12} {:<20} {:<10} {}",
                    task.id, task.app, task.request
                );
            }
            rows.push(json!({
                "id": task.id, "lang": task.lang, "verdict": word, "ms": run.ms,
                "confirmations": run.confirmations, "unasked_changes": unasked,
                "by_model": run.first.as_ref().is_some_and(|f| f.1.starts_with("Model")),
                "replies": run.replies, "paused": run.paused, "goal": run.goal,
            }));
        }
        let score = support::share(passed, tasks.len());
        support::show(&format!("{split} passed"), &score);
        let timing = support::timing(&times);
        support::show(&format!("{split} passed, request to done"), &timing);
        let out =
            json!({"passed": score, "passed_time": timing, "verdicts": counts, "tasks": rows});
        results.insert(split, out);
    }
    report.write(results.into())?;
    Ok(())
}
