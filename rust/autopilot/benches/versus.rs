//! Both sides on one Mac, one after the other with the order alternated, every
//! result in one folder. It touches nothing outside the folders it is given and
//! never posts input.
//!
//!   cargo bench --bench versus -- --reference <its program> --root <its checkout> \
//!       --home <a folder for its settings> --env NAME=VALUE ... --out <folder> \
//!       [--only rules] [--image <its fixture picture>]
//!
//! `--env` is repeated for each variable the reference needs to find its model and
//! runtime; they are its names, so they are given from outside.
//!
//! `rules` needs no model: the reference's three instant requests over its own
//! browser fixture, `--rounds` times each side. Its clock is `total_ms` (tree
//! file to first proposed action) and `rule_ms` (the rule alone); ours are the
//! same two spans, and `asked_to_proposed`, the request through the running
//! pilot with everything it reads and writes. Only `rule` is the same work on
//! both sides: the whole spans load different things. Without `--only`, its
//! `bench` commands and our other
//! benchmarks follow; those need both models and a quiet machine.

#[path = "support/screens.rs"]
mod screens;
mod support;

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const ASKS: &[(&str, &str)] = &[
    ("search", "Search the web for pizza"),
    ("scroll", "scroll down"),
    ("find", "find pizza"),
];

struct Them {
    program: String,
    root: String,
    home: String,
    env: Vec<(String, String)>,
}

impl Them {
    /// The program with its settings, caches and models kept in our folders.
    fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.current_dir(&self.root)
            .env("HOME", &self.home)
            .env("CFFIXED_USER_HOME", &self.home)
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        c
    }
}

#[derive(Default)]
struct Side {
    rule: Vec<f64>,
    whole: Vec<f64>,
    /// Ours only: the request through the running pilot.
    seat: Vec<f64>,
    acted: usize,
    asked: usize,
    picked: Option<String>,
}

fn theirs(
    them: &Them,
    ask: &str,
    runs: usize,
    tree: &Path,
    file: &Path,
    side: &mut Side,
) -> anyhow::Result<()> {
    std::fs::write(file, format!("{ask}\n").repeat(runs))?;
    let done = them
        .command()
        .args(["act", "--front", "Safari", "--json", "--tasks-file"])
        .arg(file)
        .arg("--tree-file")
        .arg(tree)
        .output()?;
    anyhow::ensure!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    for line in String::from_utf8_lossy(&done.stdout).lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        side.asked += 1;
        if d["stage"] != "rule" {
            continue;
        }
        side.acted += 1;
        let t = if d["timings"].is_object() {
            &d["timings"]
        } else {
            &d
        };
        side.rule.extend(t["rule_ms"].as_f64());
        side.whole.extend(t["total_ms"].as_f64());
        side.picked.get_or_insert_with(|| d["actions"].to_string());
    }
    Ok(())
}

fn ours(ask: &str, runs: usize, tree: &Path, side: &mut Side) -> anyhow::Result<()> {
    let brain = screens::rules_only()?;
    for _ in 0..runs {
        side.asked += 1;
        let start = Instant::now();
        let screen = screens::read(tree)?;
        let read = start.elapsed().as_secs_f64() * 1e3;
        let Some((acts, plan, judge)) = screens::decide(&brain, ask, &screen) else {
            continue;
        };
        side.acted += 1;
        side.rule.push(plan);
        side.whole.push(read + plan + judge);
        side.picked.get_or_insert(acts);
    }
    Ok(())
}

fn figures(side: &Side) -> Value {
    json!({
        "decided_by_rule": support::share(side.acted, side.asked),
        "rule": support::timing(&side.rule),
        "tree_file_to_action": support::timing(&side.whole),
        "asked_to_proposed": support::timing(&side.seat),
        "first_decision": side.picked,
    })
}

fn rules(them: &Them, out: &Path) -> anyhow::Result<()> {
    let report = support::Report::start("versus-rules");
    let rounds = support::number("rounds", 10);
    let runs = support::number("runs", 100);
    let tree = Path::new(&them.root).join("bench/everyday/safari_tree.txt");
    let file = out.join("ask.txt");
    let mut sides: BTreeMap<(&str, &str), Side> = BTreeMap::new();
    let mut loads = Vec::new();
    for round in 0..rounds {
        for (name, ask) in ASKS {
            let order: [&str; 2] = match round % 2 {
                0 => ["reference", "ours"],
                _ => ["ours", "reference"],
            };
            for who in order {
                loads.push(
                    json!({"round": round, "ask": name, "side": who, "load": support::load()}),
                );
                let side = sides.entry((*name, who)).or_default();
                match who {
                    "reference" => theirs(them, ask, runs, &tree, &file, side)?,
                    _ => {
                        ours(ask, runs, &tree, side)?;
                        let (times, first) = screens::asked(&tree, ask, runs)?;
                        side.seat.extend(times);
                        side.picked = side.picked.take().or(first);
                    }
                }
            }
        }
    }
    let mut results = Map::new();
    for ((name, who), side) in &sides {
        let f = figures(side);
        support::show(&format!("{name} {who} decided"), &f["decided_by_rule"]);
        support::show(&format!("{name} {who} rule"), &f["rule"]);
        support::show(
            &format!("{name} {who} tree file to action"),
            &f["tree_file_to_action"],
        );
        if *who == "ours" {
            support::show(
                &format!("{name} {who} asked to proposed"),
                &f["asked_to_proposed"],
            );
        }
        results.entry(name.to_string()).or_insert_with(|| json!({}))[*who] = f;
    }
    report.write(json!({"same_machine": true, "rounds": rounds, "runs_per_round": runs, "rows": results, "loads": loads}))?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let need = ["reference", "root", "home", "out"].map(support::arg);
    let [Some(program), Some(root), Some(home), Some(out)] = need else {
        println!("versus needs --reference, --root, --home and --out; nothing run");
        return Ok(());
    };
    anyhow::ensure!(
        cfg!(target_os = "macos"),
        "the reference runs on macOS only"
    );
    std::fs::create_dir_all(&out)?;
    std::fs::create_dir_all(&home)?;
    let out: PathBuf = std::fs::canonicalize(out)?;
    support::same_machine();
    let args: Vec<String> = std::env::args().collect();
    let env = args
        .windows(2)
        .filter(|w| w[0] == "--env")
        .filter_map(|w| w[1].split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let them = Them {
        program,
        root,
        home,
        env,
    };
    if support::arg("only").is_none_or(|o| o == "rules") {
        rules(&them, &out)?;
    }
    if support::arg("only").is_some() {
        return Ok(());
    }

    let file = |name: &str| out.join(name).display().to_string();
    let shots = file("shots");
    let cases = Path::new(&them.root)
        .join("bench/pointing/cases.json")
        .display()
        .to_string();
    let commands: [(&str, Vec<String>); 4] = [
        (
            "everyday",
            vec!["--out".into(), file("reference-everyday.json")],
        ),
        (
            "speed",
            vec![
                "--runs".into(),
                "30".into(),
                "--out".into(),
                file("reference-speed.json"),
            ],
        ),
        ("tasks", vec!["--out".into(), file("reference-tasks.json")]),
        (
            "pointing",
            vec![
                "--images".into(),
                shots.clone(),
                "--out".into(),
                file("reference-pointing.json"),
            ],
        ),
    ];
    let mut status = Map::new();
    for (name, args) in commands {
        let before = support::load();
        let done = them.command().args(["bench", name]).args(&args).output()?;
        std::fs::write(out.join(format!("reference-{name}.txt")), &done.stdout)?;
        status.insert(
            format!("reference {name}"),
            json!({"ok": done.status.success(), "load_before": before, "load_after": support::load()}),
        );
    }
    let mut mine: Vec<(&str, Vec<String>)> = vec![
        ("everyday", Vec::new()),
        ("tasks", Vec::new()),
        ("opinion", Vec::new()),
        (
            "pointing",
            vec!["--cases".into(), cases, "--shots".into(), shots],
        ),
        (
            "model",
            support::arg("image").map_or_else(Vec::new, |i| vec!["--image".into(), i]),
        ),
    ];
    for (name, args) in mine.drain(..) {
        let done = Command::new("cargo")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(["bench", "--bench", name, "--"])
            .args(&args)
            .args(["--out", &out.display().to_string()])
            .status()?;
        status.insert(format!("ours {name}"), json!({"ok": done.success()}));
    }
    support::Report::start("versus").write(json!({"same_machine": true, "ran": status}))?;
    Ok(())
}
