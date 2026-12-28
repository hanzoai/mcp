//! Rule decisions on screens of 50, 500 and 3,000 controls, with no model: from
//! a screen already read to the first proposed act (`plan`), and the same with
//! the guard's verdict on it (`judged`).

mod support;
#[path = "support/screens.rs"]
mod screens;

use serde_json::{json, Map};

/// The reference's three instant scenarios, then two more requests rules take.
const ASKS: &[(&str, &str)] = &[
    ("search", "Search the web for pizza"),
    ("scroll", "scroll down"),
    ("find", "find pizza"),
    ("press", "press Downloads"),
    ("label", "Reload this page"),
];

fn main() -> anyhow::Result<()> {
    let report = support::Report::start("rules");
    let runs = support::number("runs", 500);
    let brain = screens::rules_only()?;
    let mut results = Map::new();
    for size in [50usize, 500, 3000] {
        let screen = screens::made(size);
        for (name, ask) in ASKS {
            let key = format!("{name}/{size}");
            let Some((acts, _, _)) = screens::decide(&brain, ask, &screen) else {
                println!("{key:<44} not decided by a rule");
                results.insert(key, json!({"ask": ask, "rule": false}));
                continue;
            };
            let (mut planned, mut judged) = (Vec::new(), Vec::new());
            for run in 0..runs + 20 {
                let Some((_, plan, judge)) = screens::decide(&brain, ask, &screen) else {
                    anyhow::bail!("{ask}: the decision changed between runs");
                };
                if run >= 20 {
                    planned.push(plan);
                    judged.push(plan + judge);
                }
            }
            let (plan, judge) = (support::timing(&planned), support::timing(&judged));
            support::show(&format!("{key} plan"), &plan);
            support::show(&format!("{key} judged"), &judge);
            results.insert(
                key,
                json!({"ask": ask, "rule": true, "acts": acts, "plan": plan, "judged": judge}),
            );
        }
    }
    report.write(results.into())?;
    Ok(())
}
