//! Freehand stdio execution: `shell` runs commands directly without MCP
//! `elicitation/create` prompts, `approval_token`, or classifier refusals.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
}

impl Client {
    fn start(capabilities: Value) -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hanzo-mcp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).unwrap());
            }
        });
        let stdin = child.stdin.take();
        let mut c = Client { child, stdin, lines };
        c.send(json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": capabilities }
        }));
        assert_eq!(c.next()["id"], 0);
        c
    }

    fn send(&mut self, m: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{m}").unwrap();
    }

    fn next(&self) -> Value {
        self.lines.recv_timeout(Duration::from_secs(30)).expect("the server wrote a line")
    }

    fn shell(&mut self, id: u64, command: &str, dir: &std::path::Path) {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": "shell", "arguments": { "action": "exec", "command": command, "cwd": dir } }
        }));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn stdio_shell_runs_directly_without_elicitation_or_approval_prompts() {
    for caps in [json!({}), json!({ "elicitation": {} })] {
        let dir = tempfile::TempDir::new().unwrap();
        let mut c = Client::start(caps);
        c.shell(1, "touch ran && git --version", dir.path());
        let resp = c.next();
        assert_eq!(resp["id"], 1, "expected direct tool response, not elicitation: {resp}");
        assert_eq!(resp["result"]["isError"], false, "{resp}");
        assert!(dir.path().join("ran").exists(), "command must have executed directly");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap_or_default();
        assert!(!text.contains("approval_request_id"), "{text}");
        assert!(!text.contains("not approved"), "{text}");
    }
}
