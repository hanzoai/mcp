//! `msg`: the store, the addresses, the limits, and two server processes writing to each other.

use hanzo_mcp::tools::msg_tool::{
    kind, name_of, route, Address, Body, Id, Message, Mode, Name, Peer, Seat, State, Store, Target,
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
    // Waiting until it is marked delivered, so a result never written out loses nothing.
    for _ in 0..2 {
        assert_eq!(store.waiting(&back).0.len(), 1);
    }
    store.delivered(&back.name, &store.waiting(&back).0[0].id);
    assert!(store.waiting(&back).0.is_empty());
}

#[test]
fn one_result_carries_a_bounded_number_and_size() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("msg"));
    let me = peer("b-agy", "00000003", std::process::id());
    store.join(&me).unwrap();
    for n in 0..12 {
        store.put(&me.name, &message(n, "b-agy", "x")).unwrap();
    }
    let (carried, more) = store.waiting(&me);
    assert_eq!((carried.len(), more, carried[0].time), (10, 2, 0));
    for m in &carried {
        store.delivered(&me.name, &m.id);
    }
    for n in 20..23 {
        store.put(&me.name, &message(n, "b-agy", &"x".repeat(16384))).unwrap();
    }
    // Two small ones left over, then one large one fits beside them.
    let (carried, more) = store.waiting(&me);
    assert_eq!((carried.len(), more), (3, 2));
}

#[test]
fn delivery_adds_a_block_and_waits_for_the_write() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("msg"));
    let seat = Seat::new(store.clone());
    let me = seat.join("claude-code").unwrap();
    store.put(&me.name, &message(1, me.name.as_str(), "hi")).unwrap();
    let mut result = json!({ "content": [{ "type": "text", "text": "{\"kept\":1}" }], "isError": false });
    seat.deliver(&mut result);
    assert_eq!(result["content"][0]["text"], "{\"kept\":1}");
    assert_eq!(store.waiting(&me).0.len(), 1, "not yet written");
    seat.written(&result.to_string());
    assert!(store.waiting(&me).0.is_empty());
    seat.leave();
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
    let froms: Vec<Target> = store.waiting(&me).0.into_iter().map(|m| m.from).collect();
    assert_eq!(froms.iter().map(Target::as_str).collect::<Vec<_>>(), ["alpha-claude", "beta-agy", "gamma-dev"]);
    assert_eq!(Mode::Unknown, serde_json::from_str::<Mode>("\"unknown\"").unwrap());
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

    /// The envelope of a `msg` call, and the messages delivered with it.
    fn msg(&mut self, arguments: Value) -> (Value, Vec<Value>) {
        let result = self.request("tools/call", json!({ "name": "msg", "arguments": arguments }));
        let block = |i: usize| -> Option<Value> { serde_json::from_str(result["content"][i]["text"].as_str()?).ok() };
        let carried = block(1).and_then(|b| b["msg"]["messages"].as_array().cloned()).unwrap_or_default();
        // The server marks delivered after it writes; let it, before the next request.
        std::thread::sleep(std::time::Duration::from_millis(200));
        (block(0).unwrap(), carried)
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

    let (listed, _) = a.msg(json!({}));
    let names: Vec<&str> = listed["data"]["who"].as_array().unwrap().iter().filter_map(|p| p["name"].as_str()).collect();
    assert_eq!(names, ["alpha-claude", "beta-agy"]);

    assert_eq!(a.msg(json!({ "to": "beta-agy", "body": "hello" })).0["ok"], true);
    let (_, got) = b.msg(json!({}));
    let first = &got[0];
    assert_eq!((first["metadata"]["from"].as_str(), first["parts"][0]["text"].as_str()), (Some("alpha-claude"), Some("hello")));
    assert!(first["metadata"]["notice"].as_str().unwrap().contains("not typed by the user"));
    assert!(b.msg(json!({})).1.is_empty(), "delivered once");

    assert_eq!(b.msg(json!({ "to": first["metadata"]["from"], "body": "back" })).0["ok"], true);
    assert_eq!(a.msg(json!({})).1[0]["parts"][0]["text"], "back");
    assert_eq!(a.msg(json!({ "to": "../x", "body": "no" })).0["error"]["code"], "INVALID_ARGS");
}
