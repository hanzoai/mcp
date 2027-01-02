//! `who`, `msg` and `job` against a stand-in bus and queue: server processes exchange messages, which
//! go first on a result, and share jobs, each of which has one holder.

use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use hanzo_mcp::tools::job_tool::{clash, parse, view, Job, Request};
use hanzo_mcp::tools::msg_tool::{block, person_id, put_first, resolve, Entry, Refusal, Seat};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

const QUEUE: &str = "/v1/flows/engine/activities";

/// What the tools use of the bus and the queue, and no more.
#[derive(Default)]
struct Cloud {
    streams: BTreeMap<String, Vec<Value>>,
    tasks: BTreeMap<String, Value>,
}

impl Cloud {
    fn answer(&mut self, method: &str, url: &str, body: Value) -> (u16, Value) {
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let part: Vec<&str> = path.split('/').collect();
        let number = |key: &str| {
            let value = query.split('&').find_map(|q| q.strip_prefix(key)?.strip_prefix('='));
            value.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
        };
        if path == "/v1/mq/publish" {
            let stream = body["subject"].as_str().unwrap().split('.').next().unwrap().to_string();
            let Some(kept) = self.streams.get_mut(&stream) else { return (200, json!({ "ok": true })) };
            let id = &body["headers"]["Nats-Msg-Id"];
            if kept.iter().all(|m| &m["id"] != id) {
                let seq = kept.last().map_or(0, |m| m["sequence"].as_u64().unwrap()) + 1;
                let data = base64::engine::general_purpose::STANDARD.encode(body["data"].as_str().unwrap());
                kept.push(json!({
                    "id": id, "subject": body["subject"], "sequence": seq, "data": data,
                    "timestamp": format!("2027-01-01T00:00:00.{seq:09}Z")
                }));
            }
            return (200, json!({ "ok": true, "stream": stream }));
        }
        if path == "/v1/mq/stream" {
            self.streams.entry(body["name"].as_str().unwrap().to_string()).or_default();
            return (201, json!({}));
        }
        if path.starts_with("/v1/mq/stream/") {
            let Some(kept) = self.streams.get_mut(part[4]) else { return (404, json!({ "title": "Not Found" })) };
            if path.ends_with("/purge") {
                let same = kept.iter().filter(|m| m["subject"] == body["filter"]).count() as u64;
                let mut drop = same.saturating_sub(body["keep"].as_u64().unwrap());
                kept.retain(|m| {
                    let goes = m["subject"] == body["filter"] && drop > 0;
                    drop -= u64::from(goes);
                    !goes
                });
                return (200, json!({ "purged": 0 }));
            }
            if path.ends_with("/message") {
                let from = number("seq");
                let found: Vec<&Value> =
                    kept.iter().filter(|m| m["sequence"].as_u64().unwrap() >= from).take(number("limit") as usize).collect();
                return (200, json!({ "messages": found }));
            }
            return (200, json!({ "state": { "last_seq": kept.last().map_or(json!(0), |m| m["sequence"].clone()) } }));
        }
        if path == QUEUE && method == "GET" {
            return (200, json!({ "activities": self.tasks.values().collect::<Vec<_>>(), "nextCursor": "" }));
        }
        if path == QUEUE {
            let id = body["activityId"].as_str().unwrap().to_string();
            let task = json!({
                "execution": { "workflowId": id, "runId": id }, "type": body["activityType"], "input": body["input"],
                "status": "ACTIVITY_TASK_STATE_SCHEDULED", "startTime": "2027-01-01T00:00:00Z"
            });
            self.tasks.insert(id, task.clone());
            return (200, task);
        }
        let now = Utc::now();
        if path == format!("{QUEUE}/claim") {
            let task = self.tasks.get_mut(body["taskQueue"].as_str().unwrap()).unwrap();
            if task["status"] != "ACTIVITY_TASK_STATE_SCHEDULED" {
                return (204, Value::Null);
            }
            task["status"] = json!("ACTIVITY_TASK_STATE_STARTED");
            task["identity"] = body["identity"].clone();
            task["leaseEpoch"] = json!(1);
            task["leaseToken"] = json!("t");
            task["leaseExpiry"] = json!((now + Duration::hours(1)).to_rfc3339());
            return (200, task.clone());
        }
        let task = self.tasks.get_mut(part[5]).unwrap();
        if body["leaseToken"] != task["leaseToken"] {
            return (409, json!({ "error": "stale lease" }));
        }
        match part[7] {
            "complete" => {
                task["status"] = json!("ACTIVITY_TASK_STATE_COMPLETED");
                task["result"] = body["result"].clone();
                task["closeTime"] = json!(now.to_rfc3339());
            }
            "release" => {
                task["status"] = json!("ACTIVITY_TASK_STATE_SCHEDULED");
                task["lastBusyReason"] = body["reason"].clone();
            }
            other => panic!("{other} is not used here"),
        }
        (200, task.clone())
    }
}

/// An HTTP stand-in, one request per connection.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let cloud: Arc<Mutex<Cloud>> = Arc::default();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut words = first.split_whitespace();
            let (method, url) = (words.next().unwrap_or("").to_string(), words.next().unwrap_or("").to_string());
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
            let (status, out) = cloud.lock().unwrap().answer(&method, &url, body);
            let out = if out.is_null() { String::new() } else { out.to_string() };
            let _ = write!(
                reader.into_inner(),
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{out}",
                out.len()
            );
        }
    });
    base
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

    /// The content blocks of a call, parsed.
    fn call(&mut self, tool: &str, arguments: Value) -> Vec<Value> {
        let result = self.request("tools/call", json!({ "name": tool, "arguments": arguments }));
        result["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| serde_json::from_str(c["text"].as_str().unwrap()).unwrap())
            .collect()
    }

    /// The answer itself, which is the last block.
    fn ask(&mut self, tool: &str, arguments: Value) -> Value {
        self.call(tool, arguments).pop().unwrap()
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
    let base = serve();
    let home = tempfile::tempdir().unwrap();
    let mut a = Server::start(home.path(), &base, "alpha");
    let mut b = Server::start(home.path(), &base, "beta");
    let me = a.ask("msg", json!({}))["data"]["self"].clone();
    let other = b.ask("msg", json!({}))["data"]["self"].clone();
    assert!(other.as_str().unwrap().starts_with("beta-claude-code-"));
    let sent = a.ask("msg", json!({ "to": "beta", "body": "hello" }));
    assert_eq!(sent["data"], json!({ "from": me, "to": other }));

    let got = b.call("msg", json!({}));
    assert_eq!(got.len(), 2, "the messages come first");
    assert_eq!(got[0]["msg"]["messages"][0]["body"], "hello");
    assert_eq!(got[0]["msg"]["messages"][0]["from"], me);
    assert!(got[0]["msg"]["notice"].as_str().unwrap().contains("not typed by the user"));
    assert_eq!(got[1]["data"], json!({ "self": other, "waiting": 1 }));
    assert_eq!(b.call("msg", json!({})), [json!({ "ok": true, "data": { "self": other, "waiting": 0 }, "error": null, "meta": { "tool": "msg" } })]);
    let here = a.ask("who", json!({}))["data"].clone();
    assert_eq!((&here["self"], here["who"].as_array().unwrap().len()), (&me, 2));
    assert_eq!(a.ask("msg", json!({ "to": "gamma", "body": "x" }))["error"]["code"], "NOT_FOUND");
}

#[test]
fn a_job_has_one_holder_and_shares_nothing_it_touches() {
    let base = serve();
    let home = tempfile::tempdir().unwrap();
    let mut a = Server::start(home.path(), &base, "alpha");
    let mut b = Server::start(home.path(), &base, "beta");
    let me = a.ask("msg", json!({}))["data"]["self"].clone();
    let first = a.ask("job", json!({ "title": "one", "touches": ["sql-2"] }))["data"]["id"].clone();
    let second = b.ask("job", json!({ "title": "two", "touches": ["sql-2"] }))["data"]["id"].clone();

    let taken = a.ask("job", json!({ "id": first, "take": true }));
    assert_eq!((&taken["data"]["state"], &taken["data"]["by"]), (&json!("taken"), &me));
    let refused = b.ask("job", json!({ "id": first, "take": true }));
    assert_eq!(refused["error"]["message"], format!("{} has it.", me.as_str().unwrap()));
    let refused = b.ask("job", json!({ "id": second, "take": true }));
    assert!(refused["error"]["message"].as_str().unwrap().contains("touches sql-2"), "{refused}");
    assert_eq!(b.ask("job", json!({ "id": first, "result": "mine" }))["error"]["code"], "CONFLICT");

    assert_eq!(a.ask("job", json!({ "id": first, "result": "done" }))["data"]["state"], "done");
    assert_eq!(b.ask("job", json!({ "id": second, "take": true }))["ok"], true);
    assert_eq!(b.ask("job", json!({ "id": second, "back": "later" }))["data"]["note"], "later");
    let listed = a.ask("job", json!({}));
    let states: Vec<&Value> = listed["data"]["jobs"].as_array().unwrap().iter().map(|j| &j["state"]).collect();
    assert_eq!(states, ["open", "done"]);
}

#[test]
fn a_lease_that_ran_out_holds_nothing() {
    let task = json!({
        "execution": { "workflowId": "a" }, "input": { "title": "t", "touches": ["x"] },
        "status": "ACTIVITY_TASK_STATE_STARTED", "identity": "p", "leaseExpiry": "2027-01-01T01:00:00Z"
    });
    let at = |t: &str| DateTime::parse_from_rfc3339(t).unwrap().with_timezone(&Utc);
    let before = view(&task, &[], at("2027-01-01T00:59:00Z"));
    let after = view(&task, &[], at("2027-01-01T01:01:00Z"));
    assert_eq!((before.state, after.state), ("taken", "open"));
    let other = Job { id: "b".into(), ..after.clone() };
    assert_eq!(clash(&other, std::slice::from_ref(&before)), Some(&before));
    assert_eq!(clash(&other, &[after]), None);
}

#[test]
fn a_block_is_bounded_and_goes_first() {
    let entry = |seq: u64| Entry {
        name: "me".into(), seq, at: format!("t{seq}"), data: json!({ "from": "x", "body": "x".repeat(3000) }),
    };
    let big: Vec<Entry> = (1..6).map(entry).collect();
    let mail = block(&big).unwrap();
    assert_eq!(mail.next, 3);
    assert_eq!(serde_json::from_str::<Value>(&mail.block).unwrap()["msg"]["more"], 3);
    assert!(block(&[]).is_none());
    let mut result = json!({ "content": [{ "type": "text", "text": "{\"n\":123456789012345678901}" }] });
    put_first(&mut result, mail.block);
    assert_eq!(result["content"][1]["text"], "{\"n\":123456789012345678901}");
}

#[test]
fn a_name_is_an_id_or_the_start_of_one() {
    let ids = ["web-1".to_string(), "w-2".to_string()];
    assert_eq!(resolve("web", &ids), Ok("web-1".into()));
    assert_eq!(resolve("all", &ids), Ok("all".into()));
    assert_eq!(resolve("person-0a1b2c3d", &ids), Ok("person-0a1b2c3d".into()));
    assert!(matches!(resolve("w", &ids), Err(Refusal::Args(_))));
    assert!(matches!(resolve("x", &ids), Err(Refusal::Missing(_))));
}

#[test]
fn a_job_request_is_one_thing() {
    let of = |v: Value| parse(&v).ok();
    assert_eq!(of(json!({})), Some(Request::List));
    assert_eq!(of(json!({ "title": "t" })), Some(Request::Add(json!({ "title": "t" }))));
    assert_eq!(of(json!({ "id": "job-1", "take": true })), Some(Request::Take("job-1".into())));
    assert_eq!(of(json!({ "id": "job-1", "back": "why" })), Some(Request::End("job-1".into(), "back", "why".into())));
    for bad in [
        json!({ "id": "../x", "take": true }),
        json!({ "id": "job-1" }),
        json!({ "id": "job-1", "take": true, "result": "r" }),
        json!({ "take": true }),
        json!({ "goal": "no title" }),
    ] {
        assert!(parse(&bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn a_server_with_no_one_reader_has_no_messages() {
    let seat = Seat::new(std::time::Duration::ZERO);
    assert_eq!(seat.call(&json!({})).await["ok"], false);
    assert!(!seat.due());
}

/// One `hanzo-mcp` command as a person types it: whether it succeeded, stdout and stderr.
fn shell(home: &Path, base: &str, key: &str, args: &[&str]) -> (bool, String, String) {
    let done = Command::new(env!("CARGO_BIN_EXE_hanzo-mcp"))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("HANZO_API_BASE", base)
        .env("HANZO_API_KEY", key)
        .env_remove("HANZO_API_KEY_FILE")
        .env_remove("HANZO_ORG")
        .output()
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (done.status.success(), text(done.stdout), text(done.stderr))
}

/// A login's token for `subject`.
fn login(subject: &str) -> String {
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!({ "sub": subject }).to_string());
    format!("e30.{claims}.x")
}

#[test]
fn a_person_has_the_id_the_apps_give() {
    assert_eq!(person_id("a"), "person-e40c292c");
}

#[test]
fn a_person_in_a_shell_reads_and_answers_without_a_card() {
    let base = serve();
    let home = tempfile::tempdir().unwrap();
    let mut agent = Server::start(home.path(), &base, "alpha");
    let other = agent.ask("msg", json!({}))["data"]["self"].as_str().unwrap().to_string();
    let run = |args: &[&str]| shell(home.path(), &base, &login("a"), args);

    let (ok, out, err) = run(&["msg", &other, "two", "--words"]);
    assert_eq!((ok, out), (true, format!("sent\t{other}\n")), "{err}");
    let got = agent.call("msg", json!({}));
    assert_eq!(got[0]["msg"]["messages"][0]["body"], "two --words");
    assert_eq!(got[0]["msg"]["messages"][0]["from"], "person-e40c292c");

    agent.ask("msg", json!({ "to": "person-e40c292c", "body": "one\nline\u{1b}" }));
    let (_, out, _) = run(&["msg"]);
    assert!(out.contains(&format!("\t{other}\tperson-e40c292c\tone line \n")), "{out}");
    assert_eq!(out.lines().count(), 2, "{out}");
    let (_, out, _) = run(&["who"]);
    assert!(out.starts_with(&format!("{other}\tclaude-code\t")), "{out}");
    assert_eq!(out.lines().count(), 1, "a person in a shell has no card: {out}");

    // A page of messages to others does not push the person's own out.
    for n in 0..100 {
        agent.ask("msg", json!({ "to": "person-00000000", "body": n.to_string() }));
    }
    let (_, out, _) = run(&["msg"]);
    assert_eq!(out.lines().count(), 2, "{out}");
}

#[test]
fn a_person_in_a_shell_adds_takes_and_ends_a_job() {
    let base = serve();
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| shell(home.path(), &base, &login("a"), args);

    let (ok, added, err) = run(&["job", "add", "fix it", "--touches", "sql-2,main"]);
    assert!(ok, "{err}");
    let id = added.split('\t').next().unwrap().to_string();
    assert_eq!(added, format!("{id}\topen\t\tperson-e40c292c\tfix it\tsql-2,main\t\t\n"));
    let (_, taken, _) = run(&["job", "take", &id]);
    assert!(taken.starts_with(&format!("{id}\ttaken\tperson-e40c292c\t")), "{taken}");
    // Nobody else ends a person's job, card or no card.
    let (ok, _, err) = shell(home.path(), &base, &login("b"), &["job", "result", &id, "mine"]);
    assert_eq!((ok, err), (false, "CONFLICT: person-e40c292c has it.\n".to_string()));
    let mut agent = Server::start(home.path(), &base, "alpha");
    assert_eq!(agent.ask("job", json!({ "id": id, "back": "mine" }))["error"]["code"], "CONFLICT");

    let (_, done, _) = run(&["job", "result", &id, "all", "done"]);
    assert!(done.starts_with(&format!("{id}\tdone\t")) && done.ends_with("\tall done\n"), "{done}");
    assert_eq!(run(&["job"]).1.lines().count(), 1);
}

#[test]
fn a_reason_quotes_others_as_text() {
    let base = serve();
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| shell(home.path(), &base, &login("a"), args);
    let add = |title: &str| run(&["job", "add", title, "--touches", "main"]).1.split('\t').next().unwrap().to_string();
    let (first, second) = (add("bad\u{1b}title"), add("next"));
    assert!(run(&["job", "take", &first]).0);
    let (ok, _, err) = run(&["job", "take", &second]);
    assert!(!ok && err.contains("(bad title)") && !err.contains('\u{1b}'), "{err:?}");
}

/// A `hanzo` that answers `auth token --as acme/z` and refuses every other name.
#[cfg(unix)]
#[test]
fn a_named_organization_is_the_login_that_speaks() {
    use std::os::unix::fs::PermissionsExt;
    let base = serve();
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cli = bin.join("hanzo");
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in\n'auth token --as acme/z') echo {} ;;\n*) echo \"you hold no identity in $4\" >&2; exit 1 ;;\nesac\n",
        login("b")
    );
    std::fs::write(&cli, script).unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A file just written is busy while another test's fork still holds it open.
    while Command::new(&cli).output().is_err_and(|e| e.raw_os_error() == Some(26)) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let run = |org: &str| {
        let done = Command::new(env!("CARGO_BIN_EXE_hanzo-mcp"))
            .args(["msg", "all", "hi"])
            .env("HOME", home.path())
            .env("HANZO_API_BASE", &base)
            .env("HANZO_API_KEY", login("a"))
            .env_remove("HANZO_API_KEY_FILE")
            .env("HANZO_ORG", org)
            .output()
            .unwrap();
        (done.status.success(), String::from_utf8(done.stderr).unwrap())
    };
    let (ok, err) = run("acme/z");
    assert!(ok, "{err}");
    let (ok, err) = run("other");
    assert!(!ok && err.contains("you hold no identity in other"), "{err}");
}

#[test]
fn an_api_key_is_no_person() {
    let home = tempfile::tempdir().unwrap();
    let (ok, out, err) = shell(home.path(), &serve(), "sk-test", &["msg", "all", "hi"]);
    assert_eq!((ok, out.as_str()), (false, ""));
    assert!(err.starts_with("SIGNED_OUT: "), "{err}");
}
