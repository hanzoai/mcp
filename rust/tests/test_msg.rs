//! `msg`: the store, the addresses, the limits, and two server processes writing to each other.

use hanzo_mcp::tools::msg_tool::{
    kind, name_of, route, stamp, Address, Body, Id, Message, Mode, Name, Peer, State, Store, Target,
};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn peer(name: &str, id: &str, pid: u32) -> Peer {
    Peer {
        name: Name::parse(name).unwrap(),
        id: Id::parse(id).unwrap(),
        kind: Name::parse("claude").unwrap(),
        host: "here".into(),
        pid,
        cwd: "/tmp".into(),
        state: State::Idle,
        since: 1,
    }
}

fn message(n: u64, to: &str, body: &str) -> Message {
    serde_json::from_value(json!({
        "messageId": format!("{:013}-{:08x}", 1_798_761_700_000u64 + n, n),
        "role": "ROLE_AGENT", "parts": [{ "text": body }],
        "metadata": { "from": "alpha-claude", "to": to, "time": n, "mode": "unknown" }
    }))
    .unwrap()
}

/// The pid of a process that has exited and been reaped.
fn gone() -> u32 {
    let mut child = Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

#[test]
fn an_address_cannot_name_a_path() {
    for bad in ["", "../x", "a/b", ".hidden", "..", "A-b", "a b", "a@", "@host", "a@../h", "x\0y"] {
        assert!(Address::parse(bad).is_err(), "{bad:?}");
        assert!(Name::parse(bad).is_err(), "{bad:?}");
    }
    assert!(matches!(Address::parse("0123abcd"), Ok(Address::Id(_))));
    assert!(matches!(Address::parse("repo-claude"), Ok(Address::Name(_))));
    assert!(matches!(Address::parse("repo-claude@dgx"), Ok(Address::At(..))));
    assert!(matches!(Address::parse("ENG-14"), Ok(Address::Task(_))));
}

#[test]
fn a_name_is_folder_and_program() {
    assert_eq!(name_of(Path::new("/w/Sky Fall"), &kind("claude-code@2.1")).as_str(), "sky-fall-claude");
    assert_eq!(name_of(Path::new("/w/chains"), &kind("antigravity")).as_str(), "chains-agy");
    assert_eq!(name_of(Path::new("/"), &kind("")).as_str(), "root-agent");
}

#[test]
fn routing_refuses_what_it_cannot_deliver() {
    let live = [peer("a-claude", "00000001", 1), peer("a-claude", "00000002", 1), peer("b-agy", "00000003", 1)];
    let code = |s: &str| route(&Address::parse(s).unwrap(), &live, &[], "here").unwrap_err().code;
    assert_eq!(code("a-claude"), "AMBIGUOUS");
    assert_eq!(code("c-claude"), "NOT_FOUND");
    assert_eq!(code("ffffffff"), "NOT_FOUND");
    assert_eq!(code("b-agy@elsewhere"), "UNREACHABLE");
    assert_eq!(code("ENG-14"), "UNREACHABLE");
    let (name, to) = route(&Address::parse("00000002").unwrap(), &live, &[], "here").unwrap();
    assert_eq!((name.as_str(), to.as_str()), ("a-claude", "00000002"));
    assert!(route(&Address::parse("b-agy@here").unwrap(), &live, &[], "here").is_ok());
}

#[test]
fn a_dead_recipient_leaves_the_list_and_its_mail_waits() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("msg"));
    let dead = peer("b-agy", "00000003", gone());
    store.join(&dead).unwrap();
    assert!(store.who().is_empty());
    let (name, to) = route(&Address::parse("b-agy").unwrap(), &[], &store.known(), "here").unwrap();
    store.put(&name, &message(1, to.as_str(), "kept")).unwrap();

    let back = peer("b-agy", "00000004", std::process::id());
    store.join(&back).unwrap();
    assert_eq!(store.unread(&back), 1);
    assert_eq!(store.take(&back, false).unwrap().len(), 1);
    assert_eq!(store.unread(&back), 0);
    assert!(store.take(&back, false).unwrap().is_empty());
    assert_eq!(store.take(&back, true).unwrap().len(), 1);
}

#[test]
fn the_limits_hold() {
    assert!(Body::parse(&"x".repeat(16384)).is_ok());
    assert!(Body::parse(&"x".repeat(16385)).is_err());
    assert!(Body::parse("").is_err());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("msg"));
    let name = Name::parse("b-agy").unwrap();
    for n in 0..100 {
        store.put(&name, &message(n, "b-agy", "x")).unwrap();
    }
    assert_eq!(store.put(&name, &message(100, "b-agy", "x")).unwrap_err().code, "FULL");
}

#[cfg(unix)]
#[test]
fn the_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("msg");
    let store = Store::at(&root);
    store.put(&Name::parse("b-agy").unwrap(), &message(1, "b-agy", "x")).unwrap();
    let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    for folder in [root.clone(), root.join("box"), root.join("box/b-agy")] {
        assert_eq!(mode(folder), 0o700);
    }
    let file = std::fs::read_dir(root.join("box/b-agy")).unwrap().flatten().find(|e| e.path().is_file()).unwrap();
    assert_eq!(mode(file.path()), 0o600);
}

/// `schema/msg/*.json` hold one record as each server writes it; this one reads all three.
#[test]
fn records_of_all_three_servers_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("msg");
    let store = Store::at(&root);
    let me = peer("omega-agy", "0000000a", std::process::id());
    store.join(&me).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema/msg");
    for server in ["rust", "typescript", "python"] {
        let text = std::fs::read_to_string(fixtures.join(format!("{server}.json"))).unwrap();
        let parsed: Message = serde_json::from_str(&text).unwrap();
        let record: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), record, "{server}");
        let file = format!("{}.json", record["messageId"].as_str().unwrap());
        std::fs::write(root.join("box/omega-agy").join(file), text).unwrap();
    }
    let froms: Vec<Target> = store.take(&me, false).unwrap().into_iter().map(|m| m.from).collect();
    assert_eq!(froms.iter().map(Target::as_str).collect::<Vec<_>>(), ["alpha-claude", "beta-agy", "gamma-dev"]);
    assert_eq!(Mode::Unknown, serde_json::from_str::<Mode>("\"unknown\"").unwrap());
}

#[test]
fn the_count_goes_in_meta_or_beside() {
    let mut envelope = json!({ "content": [{ "type": "text", "text": "{\"ok\":true,\"meta\":{\"tool\":\"fs\"}}" }] });
    stamp(&mut envelope, 2);
    let body: Value = serde_json::from_str(envelope["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["meta"]["unread"], 2);
    let mut plain = json!({ "content": [{ "type": "text", "text": "done" }] });
    stamp(&mut plain, 0);
    assert_eq!(plain["content"].as_array().unwrap().len(), 1);
    stamp(&mut plain, 1);
    assert_eq!(plain["content"][1]["text"], "{\"meta\":{\"unread\":1}}");
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Server {
    fn start(home: &Path, folder: &str, client: &str) -> Self {
        let cwd = home.join(folder);
        std::fs::create_dir_all(&cwd).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_hanzo-mcp"))
            .current_dir(cwd)
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut server = Self { child, stdin, stdout, id: 0 };
        server.request("initialize", json!({ "protocolVersion": "2025-06-18", "clientInfo": { "name": client, "version": "1" } }));
        server
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(self.stdin, "{}", json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params })).unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    }

    fn msg(&mut self, arguments: Value) -> Value {
        let result = self.request("tools/call", json!({ "name": "msg", "arguments": arguments }));
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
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
    let home = tempfile::tempdir().unwrap();
    let mut a = Server::start(home.path(), "alpha", "claude-code");
    let mut b = Server::start(home.path(), "beta", "antigravity");

    let listed = a.msg(json!({ "action": "who" }));
    let names: Vec<&str> = listed["data"]["who"].as_array().unwrap().iter().filter_map(|p| p["name"].as_str()).collect();
    assert_eq!(names, ["alpha-claude", "beta-agy"]);

    assert_eq!(a.msg(json!({ "action": "send", "to": "beta-agy", "body": "hello" }))["ok"], true);
    assert_eq!(b.msg(json!({ "action": "who" }))["meta"]["unread"], 1);
    let got = b.msg(json!({ "action": "recv" }));
    let first = &got["data"]["messages"][0];
    assert_eq!((first["metadata"]["from"].as_str(), first["parts"][0]["text"].as_str()), (Some("alpha-claude"), Some("hello")));
    assert!(first["metadata"]["notice"].as_str().unwrap().contains("not typed by the user"));
    assert!(got["meta"].get("unread").is_none());

    let reply = b.msg(json!({ "action": "send", "to": first["metadata"]["from"], "body": "back" }));
    assert_eq!(reply["ok"], true);
    assert_eq!(a.msg(json!({ "action": "recv" }))["data"]["messages"][0]["parts"][0]["text"], "back");
    assert_eq!(a.msg(json!({ "action": "send", "to": "../x", "body": "no" }))["error"]["code"], "INVALID_ARGS");
}
