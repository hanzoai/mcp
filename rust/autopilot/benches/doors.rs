//! What each door adds: the same read through the library, through the MCP
//! tool over stdio, and through the command line. Reads only.
//!
//!   cargo bench --bench doors -- --mcp <hanzo-mcp> [--cli <hanzo>] [--runs 50]
//!
//! A door is measured only when its program is named. The command line's
//! `net computer` reaches the pilot's seat once that is wired; until then name
//! no `--cli` and the report says it is waiting.

mod support;

use hanzo_computer::native;
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// The reads every door offers, as the tool names them.
const ACTIONS: &[&str] = &["screen_size", "position", "list_windows", "screenshot"];

struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Server {
    fn start(program: &str) -> anyhow::Result<Server> {
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            anyhow::bail!("no pipes to {program}");
        };
        let mut server = Server {
            child,
            input,
            output: BufReader::new(output),
            next: 0,
        };
        server.call(
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "bench", "version": "1"}}),
        )?;
        writeln!(
            server.input,
            "{}",
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )?;
        Ok(server)
    }

    fn call(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.next += 1;
        writeln!(
            self.input,
            "{}",
            json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})
        )?;
        self.input.flush()?;
        let mut line = String::new();
        loop {
            line.clear();
            anyhow::ensure!(self.output.read_line(&mut line)? > 0, "the server closed");
            let Ok(reply) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if reply["id"] == self.next {
                anyhow::ensure!(reply["error"].is_null(), "{}", reply["error"]);
                anyhow::ensure!(reply["result"]["isError"] != true, "{}", reply["result"]);
                return Ok(reply["result"].clone());
            }
        }
    }

    fn tool(&mut self, action: &str) -> anyhow::Result<()> {
        let result = self.call(
            "tools/call",
            json!({"name": "computer", "arguments": {"action": action}}),
        )?;
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        anyhow::ensure!(
            !text.starts_with("Error")
                && !text.contains("\"ok\":false")
                && !text.contains("\"ok\": false"),
            "{}",
            text.chars().take(200).collect::<String>()
        );
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn repeated(runs: usize, mut call: impl FnMut() -> anyhow::Result<()>) -> Value {
    let (mut times, budget) = (Vec::new(), Instant::now());
    while times.len() < runs && budget.elapsed() < Duration::from_secs(15) {
        let start = Instant::now();
        if let Err(e) = call() {
            return json!({"error": e.to_string()});
        }
        times.push(start.elapsed().as_secs_f64() * 1e3);
    }
    support::timing(&times)
}

fn main() -> anyhow::Result<()> {
    let report = support::Report::start("doors");
    let runs = support::number("runs", 50);
    let mut desk = native()?;
    let mut library = Map::new();
    for action in ACTIONS {
        let figure = repeated(runs, || match *action {
            "screen_size" => desk.screen().map(drop),
            "position" => desk.pointer().map(drop),
            "list_windows" => desk.windows().map(drop),
            _ => desk.shot(None).map(drop),
        });
        support::show(&format!("library {action}"), &figure);
        library.insert((*action).into(), figure);
    }
    let mut results = Map::new();
    results.insert("display".into(), json!(std::env::var("DISPLAY").ok()));
    results.insert("library".into(), library.into());
    match support::arg("mcp") {
        Some(program) => {
            let mut server = Server::start(&program)?;
            let mut warm = Map::new();
            for action in ACTIONS {
                let figure = repeated(runs, || server.tool(action));
                support::show(&format!("mcp, server running, {action}"), &figure);
                warm.insert((*action).into(), figure);
            }
            // A process for each call: what an agent that starts one pays.
            let cold = repeated(runs.min(20), || {
                Server::start(&program)?.tool("screen_size")
            });
            support::show("mcp, new process, screen_size", &cold);
            results.insert(
                "mcp".into(),
                json!({"program": program, "running": warm, "new_process": cold}),
            );
        }
        None => {
            results.insert("mcp".into(), json!("not measured: no --mcp"));
        }
    }
    match support::arg("cli") {
        Some(program) => {
            let mut cli = Map::new();
            for action in ACTIONS {
                let figure = repeated(runs.min(20), || {
                    let done = Command::new(&program)
                        .args(["net", "computer", action, "--json"])
                        .output()?;
                    anyhow::ensure!(
                        done.status.success(),
                        "{}",
                        String::from_utf8_lossy(&done.stderr)
                            .lines()
                            .next()
                            .unwrap_or("failed")
                    );
                    Ok(())
                });
                support::show(&format!("cli {action}"), &figure);
                cli.insert((*action).into(), figure);
            }
            results.insert("cli".into(), json!({"program": program, "calls": cli}));
        }
        None => {
            results.insert(
                "cli".into(),
                json!("waiting: the command line does not reach the seat yet"),
            );
        }
    }
    report.write(results.into())?;
    Ok(())
}
