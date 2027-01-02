//! `msg` against a stand-in cloud: two server processes exchange messages, delivery is first on
//! a result and acknowledged by the next call, and the outbox holds what could not be sent.

use hanzo_mcp::tools::msg_tool::{block, put_first, Seat};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Cloud {
    sessions: Vec<String>,
    /// (to, message, acknowledged)
    mail: Vec<(String, Value, bool)>,
}

fn answer(cloud: &mut Cloud, path: &str, body: Value) -> Value {
    match path {
        "/v1/msg/join" => {
            let id = format!("s{}", cloud.sessions.len() + 1);
            cloud.sessions.push(body["name"].as_str().unwrap().to_string());
            json!({ "id": id })
        }
        "/v1/msg/who" => json!({ "who": cloud.sessions, "more": 0 }),
        "/v1/msg/send" => {
            let to = body["to"].as_str().unwrap().to_string();
            let message = json!({
                "messageId": body["messageId"], "role": "ROLE_AGENT",
                "parts": [{ "text": body["body"] }], "metadata": { "from": body["session"] }
            });
            cloud.mail.push((to.clone(), message, false));
            json!({ "messageId": body["messageId"], "to": to })
        }
        _ => {
            let acked = body["ack"].as_array().cloned().unwrap_or_default();
            for m in &mut cloud.mail {
                m.2 |= acked.contains(&m.1["messageId"]);
            }
            let waiting: Vec<&Value> =
                cloud.mail.iter().filter(|m| !m.2 && m.0 == body["session"]).map(|m| &m.1).collect();
            json!({ "messages": waiting, "more": 0 })
        }
    }
}

/// An HTTP stand-in, one request per connection.
fn serve() -> (String, Arc<Mutex<Cloud>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let cloud: Arc<Mutex<Cloud>> = Arc::default();
    let shared = cloud.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut raw = vec![0; length];
            reader.read_exact(&mut raw).unwrap();
            let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
            let out = answer(&mut shared.lock().unwrap(), &path, body).to_string();
            let _ = write!(
                reader.into_inner(),
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{out}",
                out.len()
            );
        }
    });
    (base, cloud)
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Server {
    fn start(home: &Path, base: &str, folder: &str) -> Self {
        let cwd = home.join(folder);
        std::fs::create_dir_all(&cwd).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_hanzo-mcp"))
            .current_dir(cwd)
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", home)
            .env("HANZO_API_BASE", base)
            .env("HANZO_API_KEY", "sk-test")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut server = Self { child, stdin, stdout, id: 0 };
        server.request("initialize", json!({ "protocolVersion": "2025-06-18", "clientInfo": { "name": "claude-code" } }));
        server
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(self.stdin, "{}", json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params })).unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    }

    /// The content blocks of a `msg` call, parsed.
    fn msg(&mut self, arguments: Value) -> Vec<Value> {
        let result = self.request("tools/call", json!({ "name": "msg", "arguments": arguments }));
        result["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| serde_json::from_str(c["text"].as_str().unwrap()).unwrap())
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn two_sessions_exchange_messages() {
    let (base, cloud) = serve();
    let home = tempfile::tempdir().unwrap();
    let mut a = Server::start(home.path(), &base, "alpha");
    let me = a.msg(json!({}))[0]["data"]["self"].clone();
    let mut b = Server::start(home.path(), &base, "beta");
    let other = b.msg(json!({}))[0]["data"]["self"].clone();

    assert_eq!(a.msg(json!({ "to": other, "body": "hello" }))[0]["ok"], true);
    let got = b.msg(json!({}));
    assert_eq!(got.len(), 2, "the messages come first");
    assert_eq!(got[0]["msg"]["messages"][0]["parts"][0]["text"], "hello");
    assert_eq!(got[0]["msg"]["messages"][0]["metadata"]["from"], me);
    assert!(got[0]["msg"]["notice"].as_str().unwrap().contains("not typed by the user"));
    assert!(!cloud.lock().unwrap().mail[0].2, "not acknowledged until the next call");
    assert_eq!(b.msg(json!({})).len(), 1);
    assert!(cloud.lock().unwrap().mail[0].2);
}

#[test]
fn a_block_is_bounded_and_goes_first() {
    let big: Vec<Value> = (0..5).map(|n| json!({ "messageId": n.to_string(), "parts": [{ "text": "x".repeat(3000) }] })).collect();
    let mail = block(&big, 4).unwrap();
    assert_eq!(mail.ids, ["0", "1"]);
    assert_eq!(serde_json::from_str::<Value>(&mail.block).unwrap()["msg"]["more"], 7);
    assert!(block(&[], 0).is_none());
    let mut result = json!({ "content": [{ "type": "text", "text": "{\"n\":123456789012345678901}" }] });
    put_first(&mut result, mail.block);
    assert_eq!(result["content"][1]["text"], "{\"n\":123456789012345678901}");
}

#[tokio::test]
async fn without_a_stdio_client_there_is_no_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let seat = Seat::new(dir.path().join("outbox"));
    let refused = seat.call(&json!({})).await;
    assert_eq!(refused["ok"], false);
    assert!(seat.take(vec!["1".into()]).await.is_none());
    assert_eq!(seat.arrived(), ["1"], "an acknowledgement not sent is kept");
}
