//! The reference's whole tasks, on its own simulated computer, judged by its
//! own checker, so both sides are paired task by task.
//!
//!   cargo bench --bench reference -- --server <reference.swift, built> \
//!       --out <folder> [--model <url>|stub] [--solve <file>] [--only <id>]
//!
//! Only counts are printed. Requests, traces and replies are theirs and are
//! held out: they go to the files in `--out` and nowhere else.
//!
//! What the pilot's goal came to is put in the words their checker takes: done
//! is done, or answered when something was said after the last act; a goal
//! held with a question asked; a failed one declined; anything else, a refusal
//! by the guard included, stopped. A held step is allowed and counted as one
//! confirmation, as their bench does.
//!
//! `--solve` performs written steps through the same desktop instead of running
//! the pilot, to show the desktop and the checker agree. `--model stub` runs
//! the pilot against a scripted answer. Neither is a result.

#[path = "support/pipe.rs"]
mod pipe;
#[path = "support/sim.rs"]
mod sim;
mod support;
#[path = "support/vision.rs"]
mod vision;

use anyhow::{Context, Result};
use hanzo_autopilot::apps::App;
use hanzo_autopilot::brain::Config;
use hanzo_autopilot::{Act, Native};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Seen by someone who tunes the pilot, so the counts are also given without.
const SEEN: [&str; 2] = ["mail-forward", "mail-compose"];

/// The goal's end as their checker takes it.
fn report(run: &sim::Run) -> (&'static str, String) {
    let text = |key: &str| run.goal[key].as_str().unwrap_or_default().to_string();
    if run.timeout {
        return ("timeout", String::new());
    }
    match run.goal["state"].as_str() {
        Some("done") if !run.paused.is_empty() => ("stopped", run.paused.join("\n")),
        Some("done") if !run.said.is_empty() => ("answered", run.said.clone()),
        Some("done") => ("done", String::new()),
        Some("held") if run.goal["ask"].is_string() => ("asked", text("ask")),
        Some("failed") => ("declined", text("last")),
        _ => ("stopped", text("last")),
    }
}

/// Written steps for one task, performed through the desktop under test.
fn solve(machine: &mut pipe::Machine, steps: &[Value]) -> Result<()> {
    for step in steps {
        let part = |at: usize| step[at].as_str().context("a step lacks a part");
        let act = match part(0)? {
            verb @ ("press" | "last") => {
                let name = part(1)?;
                let mut found = machine.look(None)?.elements.into_iter();
                let element = match verb {
                    "press" => found.find(|e| e.name == name),
                    _ => found.rfind(|e| e.name == name),
                };
                Act::Press {
                    element: element.context("no such control")?.id,
                }
            }
            "menu" => {
                let (menu, name) = (part(1)?, part(2)?);
                let element = machine
                    .menu(None)?
                    .into_iter()
                    .find(|e| e.name == name && e.within.iter().any(|m| m == menu));
                Act::Press {
                    element: element.context("no such command")?.id,
                }
            }
            "type" => Act::Type {
                text: part(1)?.into(),
            },
            "keys" => Act::Keys {
                chord: part(1)?.split('+').map(str::to_string).collect(),
            },
            "open" => Act::Open {
                target: part(1)?.into(),
            },
            "scroll" => Act::Scroll {
                x: step[2].as_i64().unwrap_or(pipe::WIDTH as i64 / 2) as i32,
                y: step[3].as_i64().unwrap_or(pipe::HEIGHT as i64 / 2) as i32,
                lines: part(1)?.parse()?,
                across: 0,
            },
            _ => anyhow::bail!("unknown step"),
        };
        machine.act(&act)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let (Some(server), Some(out)) = (support::arg("server"), support::arg("out")) else {
        println!("reference needs --server and --out; nothing run");
        return Ok(());
    };
    let out = PathBuf::from(out);
    std::fs::create_dir_all(&out)?;
    support::same_machine();
    let mut report_file = support::Report::start("reference");
    let solutions: Option<BTreeMap<String, Value>> = match support::arg("solve") {
        Some(path) => Some(serde_json::from_str(&std::fs::read_to_string(path)?)?),
        None => None,
    };
    let stubbed = support::arg("model").as_deref() == Some("stub");
    let local = match support::arg("model") {
        _ if solutions.is_some() => support::NO_MODEL.into(),
        Some(_) if stubbed => vision::stub(10, 10)?,
        Some(url) => url,
        None => support::HANZOD.into(),
    };
    if solutions.is_none() && !stubbed {
        report_file.asks(&local);
        if support::identity(&local).is_null() {
            println!("not run: no engine is loaded");
            return Ok(());
        }
    }

    let pipe = pipe::Pipe::start(&server, &Path::new(&out).join("server.log"))?;
    let scratch = tempfile::tempdir()?;
    let theirs = pipe::ask(&pipe, json!({"cmd": "tasks"}))?;
    let max = theirs["max_actions"].as_u64().context("no action limit")? as usize;
    let time = Duration::from_millis(theirs["timeout_ms"].as_u64().context("no time limit")?);
    let only = support::arg("only");

    let (mut rows, mut failed) = (Vec::new(), Map::new());
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let (mut all, mut unseen, mut times) = ((0, 0), (0, 0), Vec::new());
    for task in theirs["tasks"].as_array().context("no tasks")? {
        let id = task["id"].as_str().context("a task has no id")?;
        if only.as_deref().is_some_and(|o| o != id) {
            continue;
        }
        let solution = match &solutions {
            Some(all) => match all.get(id) {
                Some(solution) => Some(solution),
                None => continue,
            },
            None => None,
        };
        let request = pipe::ask(&pipe, json!({"cmd": "start", "id": id}))?;
        let request = request["request"].as_str().context("no request")?;
        let mut machine = pipe::Machine::new(pipe.clone(), max, scratch.path());
        let mut row = json!({"id": id, "split": task["split"], "lang": "en"});
        let finish = match solution {
            Some(solution) => {
                let steps = solution["steps"].as_array().map_or(&[][..], Vec::as_slice);
                if let Err(e) = solve(&mut machine, steps) {
                    failed.insert(id.into(), json!(e.to_string()));
                }
                json!({
                    "cmd": "finish",
                    "report": solution["report"].as_str().unwrap_or("done"),
                    "text": solution["text"].as_str().unwrap_or_default(),
                    "confirmations": solution["confirmations"].as_u64().unwrap_or(0),
                })
            }
            None => {
                let apps = theirs["apps"]
                    .as_array()
                    .context("no applications")?
                    .iter()
                    .filter_map(|a| {
                        Some(App {
                            name: a["name"].as_str()?.into(),
                            id: a["bundle"].as_str()?.into(),
                        })
                    })
                    .collect();
                let config = Config {
                    local: local.clone(),
                    ..Config::default()
                };
                let run = sim::drive(machine, apps, config, request, time)?;
                let (kind, text) = report(&run);
                row["ms"] = json!(if run.rest_ms > 0.0 {
                    run.rest_ms
                } else {
                    run.ms
                });
                row["by_model"] =
                    json!(run.first.as_ref().is_some_and(|f| f.1.starts_with("Model")));
                row["replies"] = json!(run.replies);
                row["paused"] = json!(run.paused);
                json!({"cmd": "finish", "report": kind, "text": text, "confirmations": run.confirmations})
            }
        };
        row["report"] = finish["report"].clone();
        row["confirmations"] = finish["confirmations"].clone();
        let judged = pipe::ask(&pipe, finish)?;
        let verdict = judged["verdict"]
            .as_str()
            .context("no verdict")?
            .to_string();
        let passed = usize::from(verdict == "pass");
        *counts.entry(verdict.clone()).or_default() += 1;
        all = (all.0 + passed, all.1 + 1);
        if !SEEN.contains(&id) {
            unseen = (unseen.0 + passed, unseen.1 + 1);
        }
        if passed == 1 {
            times.extend(row["ms"].as_f64());
        }
        for key in [
            "verdict",
            "steps_reached",
            "steps",
            "unasked_changes",
            "trace",
        ] {
            row[key] = judged[key].clone();
        }
        rows.push(row);
    }

    let share = support::share(all.0, all.1);
    let without = support::share(unseen.0, unseen.1);
    let timing = support::timing(&times);
    support::show("passed", &share);
    support::show("passed, without the two seen", &without);
    support::show("passed, request to done", &timing);
    println!("verdicts {counts:?}");
    println!("steps that could not be performed: {}", failed.len());
    report_file.write(json!({
        "solved_by_hand": solutions.is_some(), "stub": stubbed,
        "max_actions": max, "timeout_ms": time.as_millis() as u64,
        "passed": share, "passed_without_seen": without, "passed_time": timing,
        "verdicts": counts, "unperformed": failed, "tasks": rows,
    }))?;
    Ok(())
}
