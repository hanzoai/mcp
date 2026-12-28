//! A model server for tests, on this machine.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct Request {
    pub line: String,
    pub head: String,
    pub body: Value,
}

pub struct Reply {
    pub status: u16,
    pub header: Option<(&'static str, String)>,
    pub body: Value,
}

pub fn ok(body: Value) -> Reply {
    Reply {
        status: 200,
        header: None,
        body,
    }
}

pub fn chat(content: Value) -> Reply {
    ok(json!({"choices": [{"message": {"content": content.to_string()}}]}))
}

pub struct Stub {
    pub url: String,
    pub seen: Arc<Mutex<Vec<Request>>>,
}

impl Stub {
    /// Serves on `host`; 127.0.0.2 is an address the gate does not count as
    /// this computer.
    pub fn on(host: &str, answer: impl Fn(&Request) -> Reply + Send + 'static) -> Stub {
        let listener = TcpListener::bind((host, 0)).expect("bind");
        let url = format!(
            "http://{host}:{}/v1",
            listener.local_addr().expect("address").port()
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut data = Vec::new();
                let mut buffer = [0u8; 4096];
                let request = loop {
                    let Ok(n) = stream.read(&mut buffer) else {
                        break None;
                    };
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
                        if body.len() >= length {
                            break Some(Request {
                                line: head.lines().next().unwrap_or("").to_string(),
                                head: head.to_ascii_lowercase(),
                                body: serde_json::from_str(body).unwrap_or(Value::Null),
                            });
                        }
                    }
                    if n == 0 {
                        break None;
                    }
                };
                let Some(request) = request else { continue };
                let reply = answer(&request);
                log.lock().expect("log").push(request);
                // A string is a stream of events, sent as written.
                let (kind, body) = match reply.body {
                    Value::String(events) => ("text/event-stream", events),
                    body => ("application/json", body.to_string()),
                };
                let extra = reply
                    .header
                    .map(|(k, v)| format!("{k}: {v}\r\n"))
                    .unwrap_or_default();
                let _ = write!(stream, "HTTP/1.1 {} X\r\ncontent-type: {kind}\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}", reply.status, body.len());
            }
        });
        Stub { url, seen }
    }

    /// hanzod with `model` loaded, answering every chat with `content`.
    pub fn hanzod(model: &'static str, content: Value) -> Stub {
        Stub::on("127.0.0.1", move |r| {
            if r.line.contains("/engine/status") {
                ok(
                    json!({"active_models": [{"id": model, "loaded": true, "accepts": ["text", "image"]}]}),
                )
            } else if r.line.contains("/models") {
                ok(json!({"data": [{"id": model, "loaded": true}]}))
            } else {
                chat(content.clone())
            }
        })
    }

    pub fn lines(&self) -> Vec<String> {
        self.seen
            .lock()
            .expect("log")
            .iter()
            .map(|r| r.line.clone())
            .collect()
    }

    pub fn chats(&self) -> Vec<Request> {
        self.seen
            .lock()
            .expect("log")
            .iter()
            .filter(|r| r.line.contains("/chat/"))
            .cloned()
            .collect()
    }
}
