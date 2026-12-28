//! How long the seat's picture and input take on this computer's own desktop,
//! printed with the load and written to `~/.cache/hanzo-autopilot/latency.txt`.
//! The only input it sends moves the pointer to where it is at that moment.

#![cfg(unix)]

use hanzo_autopilot::ask::{Ask, Question, Reply};
use hanzo_autopilot::brain::{Brain, Config};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::{Parts, Scan};
use hanzo_autopilot::{seat, Native, Terminal};
use hanzo_computer::native;
use serde_json::{json, Value};
use std::io::Write;
use std::time::{Duration, Instant};

const RUNS: usize = 100;

struct Nothing;

impl Scan for Nothing {
    fn scan(&mut self, _: &mut dyn Native) -> anyhow::Result<Vec<Terminal>> {
        Ok(Vec::new())
    }
}

struct Unasked;

impl Ask for Unasked {
    fn ask(&self, _: Question, _: Reply) -> Result<(), String> {
        Err("nothing is asked while timing".into())
    }
}

/// Prints a line and keeps it.
fn say(line: &str) {
    println!("{line}");
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let dir = std::path::Path::new(&home).join(".cache/hanzo-autopilot");
    std::fs::create_dir_all(&dir).expect("the folder for the times");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("latency.txt"))
        .expect("latency.txt");
    writeln!(file, "{line}").expect("latency.txt");
}

fn spread(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let load = std::process::Command::new("uptime")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    say(&format!(
        "{what}: median {:.2?}, p95 {:.2?}, n {}; load{}",
        times[times.len() / 2],
        times[times.len() * 95 / 100],
        times.len(),
        load.rsplit(':').next().unwrap_or("").trim_end()
    ));
}

#[test]
#[ignore = "measures the desktop it runs on"]
fn watch_and_input() {
    let home = tempfile::tempdir().unwrap();
    // Its own router and seat, so the one serving this login is left alone.
    // Before any thread of this process exists: the only test in this file.
    std::env::set_var("XDG_RUNTIME_DIR", home.path());
    let mut eye = native().expect("the desktop");

    let (mut shots, mut pictures) = (Vec::new(), Vec::new());
    let (mut size, mut bytes) = ((0, 0), 0);
    for _ in 0..RUNS {
        let start = Instant::now();
        let shot = eye.shot(None).expect("a picture of the screen");
        shots.push(start.elapsed());
        let start = Instant::now();
        let jpeg = seat::jpeg(&shot).expect("a JPEG");
        pictures.push(start.elapsed());
        (size, bytes) = ((shot.w, shot.h), jpeg.len());
    }
    say(&format!(
        "screen {} x {}, {bytes} bytes as JPEG",
        size.0, size.1
    ));
    spread("capture", shots);
    spread("encode", pictures);

    let store = home.path().join("memory.db");
    let held = seat::hold(
        move || {
            Ok(Parts {
                native: native()?,
                watch: Box::new(Nothing),
                store: Store::open(&store, 1)?,
                brain: Brain::new(Config::default())?,
                apps: Vec::new(),
            })
        },
        Box::new(Unasked),
    )
    .expect("the seat");
    let node = zapd::Node::join("cli/timing", zapd::frame::ROLE_CONSUMER, "hanzo", &[]);
    let end = Instant::now() + Duration::from_secs(20);
    let to = loop {
        if let Some(to) = zapd::block_on(seat::find(&node)).ok().flatten() {
            break to;
        }
        assert!(Instant::now() < end, "no seat on the router");
        std::thread::sleep(Duration::from_millis(10));
    };
    let ask = |action: &str, args: Value| {
        let payload = seat::encode(action, &[("args".into(), args.to_string())]);
        zapd::block_on(node.call(&to, payload, Duration::from_secs(30))).expect(action)
    };

    let start = Instant::now();
    ask("watch", json!({"have": 0}));
    say(&format!("first watch: {:.1?}", start.elapsed()));
    let watches = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            ask("watch", json!({"have": 0}));
            start.elapsed()
        })
        .collect();
    spread("watch for the picture already taken", watches);

    let mut moves = Vec::new();
    for _ in 0..RUNS {
        // Wherever the pointer is now, so a person using the mouse keeps it.
        let (x, y) = eye.pointer().expect("the pointer");
        let start = Instant::now();
        let answer = ask("move", json!({"x": x, "y": y}));
        moves.push(start.elapsed());
        let answer: Value = serde_json::from_slice(&answer).expect("JSON");
        assert_eq!(answer["ok"], true, "{answer}");
        std::thread::sleep(Duration::from_millis(10));
    }
    spread("input to delivered", moves);
    drop(held);
}
