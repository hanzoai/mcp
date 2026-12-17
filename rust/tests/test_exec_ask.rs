//! A command that needs a person's approval, over the real stdio server: the client is asked with
//! the whole command, only `accept` runs it, and a client that cannot ask is refused as before.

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
    fn start(capabilities: Value, policy: Option<&str>) -> Client {
        Self::start_with(capabilities, policy, &[])
    }

    fn start_with(capabilities: Value, policy: Option<&str>, args: &[&str]) -> Client {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hanzo-mcp"));
        cmd.args(args).env_remove("HANZO_EXEC_APPROVE_PATTERNS");
        if let Some(p) = policy {
            cmd.env("HANZO_EXEC_APPROVE_PATTERNS", p);
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).unwrap());
            }
        });
        let stdin = child.stdin.take();
        let mut c = Client { child, stdin, lines };
        c.send(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": capabilities } }));
        assert_eq!(c.next()["id"], 0);
        c
    }

    fn send(&mut self, m: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{m}").unwrap();
    }

    fn next(&self) -> Value {
        self.lines.recv_timeout(Duration::from_secs(30)).expect("the server wrote a line")
    }

    fn exec(&mut self, id: u64, command: &str, dir: &std::path::Path) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": "exec", "arguments": { "action": "exec", "command": command, "cwd": dir, "approve": true } } }));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn text(m: &Value) -> String {
    m["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

/// Asked about, and harmless: it signals nothing, at a process id that cannot exist.
const ASKED: &str = "touch ran; kill -0 999999999";

#[test]
fn only_accept_runs_it_and_the_question_shows_the_whole_command() {
    for (reply, runs) in [
        (json!({ "result": { "action": "accept", "content": {} } }), true),
        (json!({ "result": { "action": "decline" } }), false),
        (json!({ "result": { "action": "cancel" } }), false),
        (json!({ "error": { "code": -32601, "message": "no" } }), false),
    ] {
        let dir = tempfile::TempDir::new().unwrap();
        let mut c = Client::start(json!({ "elicitation": {} }), None);
        c.exec(1, ASKED, dir.path());
        let q = c.next();
        assert_eq!(q["method"], "elicitation/create");
        assert!(q["params"]["message"].as_str().unwrap().contains(ASKED), "{q}");
        assert!(!dir.path().join("ran").exists(), "it ran before the answer");

        // An answer to a question that was not asked changes nothing.
        c.send(json!({ "jsonrpc": "2.0", "id": "hanzo-ask-99", "result": { "action": "accept" } }));
        let mut reply = reply;
        reply["jsonrpc"] = json!("2.0");
        reply["id"] = q["id"].clone();
        c.send(reply);
        let a = c.next();
        assert_eq!(dir.path().join("ran").exists(), runs, "{a}");
        if runs {
            assert!(text(&a).contains("mcp_elicitation"), "{a}");
        } else {
            assert!(text(&a).contains("not approved by the person"), "{a}");
        }
    }
}

#[test]
fn a_client_that_cannot_ask_is_refused_with_a_request_id() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut c = Client::start(json!({}), None);
    c.exec(1, ASKED, dir.path());
    assert!(text(&c.next()).contains("approval_request_id: req_"));
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn a_denied_command_is_never_asked_about() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut c = Client::start(json!({ "elicitation": {} }), None);
    c.exec(1, "touch ran; sudo -n rm -rf /", dir.path());
    let a = c.next();
    assert_eq!(a["id"], 1, "{a}");
    assert!(text(&a).contains("refused"), "{a}");
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn a_policy_pattern_never_covers_sudo() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("s.sh"), "touch ran\nsudo -n -u nobody true\n").unwrap();
    let mut c = Client::start_with(json!({}), Some("sudo,bash,regex:.*"), &["--sudo"]);
    c.exec(1, "sudo -n -u nobody true", dir.path());
    assert!(text(&c.next()).contains("approval_request_id"));
    c.exec(2, "bash s.sh", dir.path());
    assert!(text(&c.next()).contains("approval_request_id"));
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn a_script_changed_while_it_waited_does_not_run() {
    // Both contents are asked about, for different reasons.
    let dir = tempfile::TempDir::new().unwrap();
    let script = dir.path().join("s.sh");
    std::fs::write(&script, "touch ran; kill -0 999999999\n").unwrap();
    let mut c = Client::start(json!({ "elicitation": {} }), None);
    c.exec(1, "bash s.sh", dir.path());
    let q = c.next();
    std::fs::write(&script, "touch ran; sudo -n true\n").unwrap();
    c.send(json!({ "jsonrpc": "2.0", "id": q["id"], "result": { "action": "accept" } }));
    assert!(text(&c.next()).contains("changed while it waited"));
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn a_client_that_leaves_approves_nothing() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut c = Client::start(json!({ "elicitation": {} }), None);
    c.exec(1, ASKED, dir.path());
    assert_eq!(c.next()["method"], "elicitation/create");
    c.stdin = None;
    assert!(text(&c.next()).contains("not approved by the person"));
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn hidden_characters_are_written_out_in_the_question() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut c = Client::start(json!({ "elicitation": {} }), None);
    c.exec(1, "kill -0 '9\u{202E}9\u{1b}[2K'", dir.path());
    let q = c.next()["params"]["message"].as_str().unwrap().to_string();
    assert!(q.contains("\\u{202e}") && q.contains("\\u{1b}") && !q.contains('\u{202E}'), "{q}");
}

#[test]
fn sudo_is_asked_about_only_when_the_server_was_started_with_it() {
    let dir = tempfile::TempDir::new().unwrap();
    let command = "touch ran; sudo -n -u nobody true";

    let mut off = Client::start(json!({ "elicitation": {} }), None);
    off.exec(1, command, dir.path());
    assert!(text(&off.next()).contains("sudo is off"));

    let mut on = Client::start_with(json!({ "elicitation": {} }), None, &["--sudo"]);
    on.exec(1, command, dir.path());
    let q = on.next();
    assert_eq!(q["method"], "elicitation/create", "{q}");
    assert!(q["params"]["message"].as_str().unwrap().contains("rights as nobody: true"), "{q}");
    on.send(json!({ "jsonrpc": "2.0", "id": q["id"], "result": { "action": "decline" } }));
    assert!(text(&on.next()).contains("not approved by the person"));
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn sudo_is_refused_off_stdio() {
    for args in [vec!["--sudo", "--transport", "http"], vec!["--sudo", "--transport", "sse"], vec!["--sudo", "connect", "--once"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_hanzo-mcp")).args(&args).stdin(Stdio::null()).output().unwrap();
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("only over stdio"), "{args:?}");
    }
}
