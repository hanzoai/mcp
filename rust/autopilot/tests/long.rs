//! Goals on a desktop of their own: a seat with a stub in the model's place,
//! asked through the router as another program would, and restarted in the
//! middle of a goal.
//!
//! It needs a desktop installed, so it runs when asked for:
//! `cargo test --test long -- --ignored three_goals`.

#![cfg(target_os = "linux")]

#[path = "../benches/support/stage.rs"]
mod stage;

use anyhow::Result;
use hanzo_autopilot::ask::{Answer, Ask, Question, Reply};
use hanzo_autopilot::brain::{Brain, Config};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::Parts;
use hanzo_autopilot::terminals::Watch;
use hanzo_autopilot::{apps, seat, Act, Mode, Native};
use hanzo_computer::native;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// The person at this desktop, who says yes and is heard to.
struct Person;

impl Ask for Person {
    fn ask(&self, question: Question, reply: Reply) -> Result<(), String> {
        println!("ALLOWED {:?}", question.pending.step.why);
        reply.send(Answer::Once);
        Ok(())
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
}

#[test]
#[ignore = "the seat's own process, started by three_goals"]
fn holds() {
    let home = home();
    let url = std::fs::read_to_string(home.join("stub")).expect("stub");
    let store = home.join("memory.db");
    let seat = seat::hold(
        move || {
            Ok(Parts {
                native: native()?,
                watch: Box::new(Watch::new()),
                store: Store::open(&store, 1)?,
                brain: Brain::new(Config {
                    local: url,
                    ..Config::default()
                })?,
                apps: apps::installed(),
            })
        },
        Box::new(Person),
    )
    .expect("the seat");
    let events = seat.subscribe();
    seat.set_mode(Mode::Autopilot);
    for event in events {
        println!("EVENT {}", serde_json::to_string(&event).unwrap());
    }
}

/// hanzod with Zen loaded. It plans "look after the build"; it has no other
/// opinion.
fn model() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/v1", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut data = Vec::new();
            let mut buffer = [0u8; 4096];
            let (line, body) = loop {
                let n = stream.read(&mut buffer).unwrap_or(0);
                data.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&data);
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if body.len() >= length || n == 0 {
                        break (
                            head.lines().next().unwrap_or("").to_string(),
                            body.to_string(),
                        );
                    }
                }
                if n == 0 {
                    break (String::new(), String::new());
                }
            };
            let reply = if line.contains("/engine/status") {
                json!({"active_models": [{"id": "zen7", "loaded": true}]})
            } else if line.contains("/models") {
                json!({"data": [{"id": "zen7", "loaded": true}]})
            } else {
                let body: Value = serde_json::from_str(&body).unwrap_or_default();
                let system = body["messages"][0]["content"].as_str().unwrap_or_default();
                let user = body["messages"][1]["content"].as_str().unwrap_or_default();
                println!(
                    "MODEL {}",
                    user.split_once("\nGoal: ").map_or("choice", |(_, t)| t)
                );
                let answer = if system.starts_with("You work") {
                    plan(user)
                } else {
                    json!({"id": "none"})
                };
                json!({"choices": [{"message": {"content": answer.to_string()}}]})
            };
            let body = reply.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// Two parts with a command to be waited out between them.
fn plan(user: &str) -> Value {
    let done = user.split_once("Acts done:\n").map_or("", |(_, rest)| rest);
    let act = |step: Value| json!({"at": "", "next": "act", "steps": [step]});
    if !done.contains("open Text Editor") {
        act(json!({"open": "Text Editor"}))
    } else if !done.contains("alpha-part") {
        act(json!({"type": "alpha-part"}))
    } else if !done.contains("wait for sleep") {
        json!({"at": "", "next": "wait", "until": {"terminal": "sleep"}})
    } else if !done.contains("omega-part") {
        act(json!({"type": "omega-part"}))
    } else {
        json!({"at": "", "next": "done"})
    }
}

/// The seat's process; ended when dropped, as a crash would end it.
struct Holder(Child);

impl Holder {
    fn start(node: &zapd::Node) -> Holder {
        let child = Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", "holds", "--ignored", "--nocapture"])
            .spawn()
            .expect("the seat");
        let holder = Holder(child);
        let end = Instant::now() + Duration::from_secs(20);
        while !matches!(
            zapd::block_on(seat::call(
                node,
                "status",
                &json!({}),
                Duration::from_secs(2)
            )),
            Ok(Some(_))
        ) {
            assert!(Instant::now() < end, "no seat on the router");
            std::thread::sleep(Duration::from_millis(100));
        }
        holder
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn call(node: &zapd::Node, action: &str, args: Value) -> Value {
    let answer = zapd::block_on(seat::call(node, action, &args, Duration::from_secs(20)))
        .expect("call")
        .expect("the seat");
    assert_eq!(answer["ok"], true, "{answer}");
    answer["data"].clone()
}

/// The goal once `when` holds of it, or as it is after a minute.
fn until(node: &zapd::Node, id: u64, when: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let goal = call(node, "goals", json!({"goal": id}));
        if when(&goal) || Instant::now() >= end {
            return goal;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Ended, or waiting for words. A held step is answered by the person here.
fn over(goal: &Value) -> bool {
    matches!(goal["state"].as_str(), Some("done" | "failed" | "stopped")) || goal["ask"].is_string()
}

fn shown(goal: &Value) -> String {
    let mut goal = goal.clone();
    goal.as_object_mut().unwrap().remove("log");
    goal.to_string()
}

/// Every text on the screen that holds `word`.
fn texts(eye: &mut dyn Native, word: &str) -> Vec<String> {
    let mut found = Vec::new();
    for window in eye.windows().expect("windows") {
        let Ok(tree) = eye.look(Some(window.id)) else {
            continue;
        };
        for element in tree.elements {
            if let Ok(text) = eye.text(element.id, 4000) {
                if text.contains(word) {
                    found.push(format!("{}: {text:?}", window.app));
                }
            }
        }
    }
    found
}

#[test]
#[ignore = "needs a desktop installed"]
fn three_goals() {
    let args = ["three_goals", "--exact", "--ignored", "--nocapture"].map(String::from);
    let out = tempfile::tempdir().unwrap();
    if let Some(passed) = stage::enter(&args, out.path()).unwrap() {
        assert!(passed);
        return;
    }
    std::fs::write(home().join("stub"), model()).expect("stub");
    let mut shell = Command::new("gnome-terminal")
        .args(["--wait", "--", "bash", "--norc"])
        .spawn()
        .expect("gnome-terminal");
    let node = zapd::Node::join("cli/driver", zapd::frame::ROLE_CONSUMER, "hanzo", &[]);
    let holder = Holder::start(&node);
    let mut eye = native().expect("the desktop");
    let end = Instant::now() + Duration::from_secs(20);
    let terminal = loop {
        let windows = eye.windows().expect("windows");
        if let Some(w) = windows
            .into_iter()
            .find(|w| w.app.to_lowercase().contains("terminal"))
        {
            break w;
        }
        assert!(Instant::now() < end, "no terminal");
        std::thread::sleep(Duration::from_millis(100));
    };
    let type_in_terminal = |eye: &mut dyn Native, line: &str| {
        eye.act(&Act::Focus {
            window: terminal.id,
        })
        .expect("focus");
        std::thread::sleep(Duration::from_millis(500));
        eye.act(&Act::Type {
            text: line.to_string(),
        })
        .expect("type");
        eye.act(&Act::Keys {
            chord: vec!["enter".into()],
        })
        .expect("enter");
        std::thread::sleep(Duration::from_millis(500));
    };

    let ask = |request: &str| {
        let id = call(&node, "ask", json!({"text": request}))["goal"]
            .as_u64()
            .expect("id");
        let goal = until(&node, id, over);
        assert_eq!(goal["state"], "done", "{}", shown(&goal));
    };

    ask("open Text Editor then type the quick brown fox");
    assert!(!texts(eye.as_mut(), "the quick brown fox").is_empty());

    type_in_terminal(eye.as_mut(), "printf 'ant\\nzebra\\nyak\\n'");
    eye.act(&Act::Focus {
        window: terminal.id,
    })
    .expect("focus");
    ask("find zebra");

    type_in_terminal(eye.as_mut(), "sleep 25; echo built");
    let id = call(&node, "ask", json!({"text": "look after the build"}))["goal"]
        .as_u64()
        .expect("id");
    let waiting = until(&node, id, |g| !g["wait"].is_null() || over(g));
    assert!(!waiting["wait"].is_null(), "{}", shown(&waiting));
    drop(holder);
    let _holder = Holder::start(&node);
    let goal = until(&node, id, over);
    assert_eq!(goal["state"], "done", "{}", shown(&goal));
    for part in ["alpha-part", "omega-part"] {
        assert!(!texts(eye.as_mut(), part).is_empty(), "{part}");
    }
    let _ = shell.kill();
    let _ = shell.wait();
}
