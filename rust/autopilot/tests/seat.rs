//! One seat on a real router, over a desktop that only records.

#![cfg(unix)]

use anyhow::Result;
use hanzo_autopilot::ask::{Answer, Ask, Question, Reply};
use hanzo_autopilot::brain::{Brain, Config};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::{Parts, Scan};
use hanzo_autopilot::seat::{self, encode, Seat};
use hanzo_autopilot::{Act, Element, Mode, Native, Rect, Role, Terminal, Tree, Window};
use hanzo_computer::Shot;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zapd::frame::{self, Descriptor, Frame};

/// How long anything here may take before the test says it is stuck.
const HUNG: Duration = Duration::from_secs(60);

const RECT: Rect = Rect {
    x: 0,
    y: 0,
    w: 100,
    h: 100,
};

#[derive(Clone, Default)]
struct Desk(Arc<Mutex<Vec<Act>>>);

fn element(id: u64, role: Role, name: &str) -> Element {
    Element {
        id,
        role,
        name: name.into(),
        value: None,
        rect: RECT,
        window: 1,
        pid: 100,
        enabled: true,
        focused: false,
        showing: true,
        secret: false,
        on: None,
        within: Vec::new(),
    }
}

fn window() -> Window {
    Window {
        id: 1,
        pid: 100,
        app: "calculator".into(),
        title: "calculator".into(),
        rect: RECT,
        focused: true,
    }
}

impl Native for Desk {
    fn menu(&mut self, _: Option<u64>) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }

    fn read(&mut self, _: Option<hanzo_autopilot::Rect>) -> Result<Vec<hanzo_computer::Word>> {
        Ok(Vec::new())
    }

    fn screens(&mut self) -> Result<Vec<hanzo_computer::Screen>> {
        Ok(Vec::new())
    }

    fn over(&mut self, _: i32, _: i32) -> Result<Option<u64>> {
        Ok(None)
    }

    // It cannot say what changed, so everything is read again.
    fn wait(&mut self, _: Duration) -> Result<bool> {
        Ok(true)
    }

    fn windows(&mut self) -> Result<Vec<Window>> {
        Ok(vec![window()])
    }
    fn look(&mut self, _: Option<u64>) -> Result<Tree> {
        let presses = self.0.lock().unwrap().len();
        Ok(Tree {
            window: window(),
            elements: vec![
                element(3, Role::Button, "7"),
                element(4, Role::Text, &format!("pressed {presses}")),
            ],
        })
    }
    fn terminals(&mut self) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }
    fn text(&mut self, _: u64, _: usize) -> Result<String> {
        Ok(String::new())
    }
    fn act(&mut self, act: &Act) -> Result<()> {
        self.0.lock().unwrap().push(act.clone());
        Ok(())
    }
    fn shot(&mut self, _: Option<Rect>) -> Result<Shot> {
        Ok(Shot {
            w: 1,
            h: 1,
            rgba: vec![0; 4],
        })
    }
    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok((100, 100))
    }
    fn pointer(&mut self) -> Result<(i32, i32)> {
        Ok((0, 0))
    }
    fn idle(&mut self) -> Result<Duration> {
        Ok(Duration::from_secs(3600))
    }
}

struct Nothing;

impl Scan for Nothing {
    fn scan(&mut self, _: &mut dyn Native) -> Result<Vec<Terminal>> {
        Ok(Vec::new())
    }
}

struct Put {
    window: bool,
    asked: Mutex<Sender<(Question, Reply)>>,
}

impl Ask for Put {
    fn window(&self) -> bool {
        self.window
    }
    fn ask(&self, question: Question, reply: Reply) -> Result<(), String> {
        let _ = self.asked.lock().unwrap().send((question, reply));
        Ok(())
    }
}

type Asked = Receiver<(Question, Reply)>;

fn hold(desk: &Desk, store: PathBuf, window: bool) -> Result<(Seat, Asked)> {
    let (asked, questions) = channel();
    let desk = desk.clone();
    let theirs = desk.clone();
    let seat = seat::hold_on(
        move || {
            Ok(Parts {
                native: Box::new(desk),
                watch: Box::new(Nothing),
                store: Store::open(&store, 30)?,
                brain: Brain::new(Config {
                    local: "http://127.0.0.1:1".into(),
                    ..Config::default()
                })?,
                apps: Vec::new(),
            })
        },
        Box::new(Put {
            window,
            asked: Mutex::new(asked),
        }),
        Arc::new(move || Ok(Box::new(theirs.clone()) as Box<dyn Native>)),
    )?;
    Ok((seat, questions))
}

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + HUNG;
    loop {
        if let Some(found) = ready() {
            return found;
        }
        assert!(Instant::now() < end, "stuck waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn call(node: &zapd::Node, action: &str, args: Value) -> Value {
    until(action, || {
        zapd::block_on(seat::call(node, action, &args, Duration::from_secs(10)))
            .ok()
            .flatten()
    })
}

/// One watch: the envelope and the picture after it.
fn watch(node: &zapd::Node, have: u64) -> (Value, Vec<u8>) {
    let to = until("the seat", || {
        zapd::block_on(seat::find(node)).ok().flatten()
    });
    let payload = encode(
        "watch",
        &[("args".into(), json!({"have": have}).to_string())],
    );
    let answer = zapd::block_on(node.call(&to, payload, Duration::from_secs(20))).expect("watch");
    let n = u32::from_le_bytes(answer[..4].try_into().unwrap()) as usize;
    let envelope = serde_json::from_slice(&answer[4..4 + n]).expect("JSON");
    (envelope, answer[4 + n..].to_vec())
}

/// A client on the router's socket that asked for events.
fn listen() -> UnixStream {
    let mut stream = UnixStream::connect(zapd::socket_path()).expect("router");
    stream.set_read_timeout(Some(HUNG)).unwrap();
    let hello = Frame::new(
        frame::HELLO,
        "cli/listener",
        "",
        frame::encode_hello(&Descriptor {
            role: frame::ROLE_CONSUMER,
            brand: "hanzo".into(),
            caps: Vec::new(),
            attrs: Vec::new(),
        }),
    );
    stream.write_all(&hello.encode()).unwrap();
    let route = Frame::new(
        frame::ROUTE,
        "cli/listener",
        seat_id(),
        encode("events", &[("args".into(), "{}".into())]),
    );
    stream.write_all(&route.encode()).unwrap();
    stream
}

fn seat_id() -> String {
    static NODE: std::sync::OnceLock<zapd::Node> = std::sync::OnceLock::new();
    let node =
        NODE.get_or_init(|| zapd::Node::join("cli/finder", frame::ROLE_CONSUMER, "hanzo", &[]));
    until("the seat", || {
        zapd::block_on(seat::find(node)).ok().flatten()
    })
}

/// The daemon's door: takes the seat's next wait and joins a caller to it.
fn dialled(door: &UnixListener, caller: &str) -> UnixStream {
    let (mut stream, _) = door.accept().expect("the seat dials");
    stream.set_read_timeout(Some(HUNG)).unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).expect("the seat's request");
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    assert!(head.starts_with("GET /v1/computer/seat "), "{head}");
    let answer =
        format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: zapd\r\nCaller: {caller}\r\n\r\n");
    stream.write_all(answer.as_bytes()).unwrap();
    stream
}

fn ask(stream: &mut UnixStream, action: &str, args: Value) -> Value {
    let route = Frame::new(
        frame::ROUTE,
        "far/test",
        seat::PROVIDER,
        encode(action, &[("args".into(), args.to_string())]),
    );
    stream.write_all(&route.encode()).unwrap();
    serde_json::from_slice(&next(stream, frame::RESPONSE).payload).expect("an envelope")
}

/// The next frame of the given type.
fn next(stream: &mut impl Read, typ: u8) -> Frame {
    loop {
        let mut head = [0; 4];
        stream.read_exact(&mut head).expect("frame");
        let mut body = vec![0; u32::from_le_bytes(head) as usize];
        stream.read_exact(&mut body).expect("frame");
        let whole = [head.to_vec(), body].concat();
        let frame = zapd::block_on(Frame::read(&mut whole.as_slice()))
            .expect("read")
            .expect("a frame");
        if frame.typ == typ {
            return frame;
        }
    }
}

#[test]
fn one_seat_answers_the_login() {
    // Short, so that a socket under it has a name the system takes.
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let run = tempfile::tempdir().unwrap();
    // Before any thread of this process exists: the only test in this file.
    std::env::set_var("HOME", home.path());
    std::env::set_var("XDG_RUNTIME_DIR", run.path());
    std::env::remove_var("XDG_DATA_HOME");
    let data = dirs::data_local_dir().unwrap().join("hanzo");
    std::fs::create_dir_all(&data).unwrap();
    let door = UnixListener::bind(data.join("door.sock")).unwrap();
    let store = home.path().join("autopilot.db");
    let desk = Desk::default();

    let (seat, questions) = hold(&desk, store.clone(), false).expect("the seat");
    assert!(
        hold(&desk, store.clone(), false).is_err(),
        "a second holder got the seat"
    );

    let node = zapd::Node::join("cli/test", frame::ROLE_CONSUMER, "hanzo", &[]);
    let status = call(&node, "status", json!({}));
    assert_eq!(status["data"]["mode"], "manual", "{status}");

    let raise = call(&node, "mode", json!({"value": "autopilot"}));
    assert_eq!(raise["ok"], false, "{raise}");
    let allow = call(&node, "answer", json!({"step": 1, "allow": true}));
    assert_eq!(allow["ok"], false, "{allow}");
    let unknown = call(&node, "shutdown", json!({}));
    assert_eq!(unknown["ok"], false, "{unknown}");

    // From another computer: an agent is held to the agent's rule, and a person
    // is the person at the desk.
    let mut far = dialled(&door, "agent");
    let raise = ask(&mut far, "mode", json!({"value": "cowork"}));
    assert_eq!(raise["ok"], false, "{raise}");
    let allow = ask(&mut far, "answer", json!({"step": 1, "allow": true}));
    assert_eq!(allow["ok"], false, "{allow}");
    let mut far = dialled(&door, "person");
    let raise = ask(&mut far, "mode", json!({"value": "cowork"}));
    assert_eq!(raise["ok"], true, "{raise}");
    let allow = ask(&mut far, "answer", json!({"step": 1, "allow": true}));
    assert_eq!(allow["ok"], true, "{allow}");
    let lower = ask(&mut far, "mode", json!({"value": "manual"}));
    assert_eq!(lower["ok"], true, "{lower}");

    let watching = ask(&mut far, "events", json!({}));
    assert_eq!(watching["ok"], true, "{watching}");

    let mut listener = listen();
    next(&mut listener, frame::RESPONSE);

    // Another program's act waits for the person, who allows it once.
    let sent = call(&node, "ask", json!({"text": "press 7"}));
    assert_eq!(sent["ok"], true, "{sent}");
    let (question, reply) = questions.recv_timeout(HUNG).expect("a question");
    assert_eq!(question.app, "calculator");
    assert!(desk.0.lock().unwrap().is_empty());
    let event = next(&mut listener, frame::EVENT);
    serde_json::from_slice::<Value>(&event.payload).expect("an event is JSON");
    reply.send(Answer::Once);
    until("the press", || desk.0.lock().unwrap().first().cloned());
    assert_eq!(desk.0.lock().unwrap()[0], Act::Press { element: 3 });

    // The request is a saved goal, seen and stopped by its number.
    let id = sent["data"]["goal"].clone();
    let one = until("the goal", || {
        let one = call(&node, "goals", json!({ "goal": id }));
        (one["data"]["state"] == "done").then_some(one)
    });
    assert_eq!(one["data"]["by"]["caller"], "agent", "{one}");
    assert!(
        one["data"]["log"].as_array().is_some_and(|l| !l.is_empty()),
        "{one}"
    );
    let all = call(&node, "goals", json!({}));
    assert_eq!(all["data"][0]["id"], id, "{all}");
    assert!(all["data"][0].get("memo").is_none(), "{all}");
    let stopped = call(&node, "stop", json!({"goal": id.to_string()}));
    assert_eq!(stopped["ok"], true, "{stopped}");

    // A watcher gets the picture, waits for news, and its acts arrive.
    let (first, picture) = watch(&node, 0);
    assert_eq!(first["data"]["changed"], true, "{first}");
    assert_eq!(picture.get(..2), Some(&[0xff, 0xd8][..]), "a JPEG");
    let view = first["data"]["view"].as_u64().unwrap();
    let (same, picture) = watch(&node, view);
    assert_eq!(same["data"]["changed"], false, "{same}");
    assert!(picture.is_empty());
    let clicked = call(&node, "click", json!({"x": 5, "y": 6}));
    assert_eq!(clicked["ok"], true, "{clicked}");
    let typed = call(&node, "type", json!({"text": "hi"}));
    assert_eq!(typed["ok"], true, "{typed}");
    let sent = desk.0.lock().unwrap().clone();
    assert_eq!(
        sent[sent.len() - 2..],
        [
            Act::Click {
                x: 5,
                y: 6,
                button: Default::default(),
                count: 1
            },
            Act::Type { text: "hi".into() }
        ]
    );
    let wrong = call(&node, "focus_window", json!({"title": "no such"}));
    assert_eq!(wrong["ok"], false, "{wrong}");

    // The person far away was told, reads how things stand, asks and stops.
    let event = next(&mut far, frame::EVENT);
    serde_json::from_slice::<Value>(&event.payload).expect("an event is JSON");
    let route = Frame::new(
        frame::ROUTE,
        "far/test",
        seat::PROVIDER,
        encode("watch", &[("args".into(), "{}".into())]),
    );
    far.write_all(&route.encode()).unwrap();
    let seen = next(&mut far, frame::RESPONSE).payload;
    let head = 4 + u32::from_le_bytes(seen[..4].try_into().unwrap()) as usize;
    assert_eq!(seen.get(head..head + 2), Some(&[0xff, 0xd8][..]), "a JPEG");
    for (action, args) in [
        ("status", json!({})),
        ("click", json!({"x": 5, "y": 6})),
        ("ask", json!({"text": "press 7"})),
        ("stop", json!({})),
    ] {
        let answer = ask(&mut far, action, args);
        assert_eq!(answer["ok"], true, "{action}: {answer}");
    }

    // The app takes the seat, and the saved mode goes with the store.
    seat.set_mode(Mode::Cowork);
    until("the mode", || (seat.mode() == Mode::Cowork).then_some(()));
    let (app, _asked) = hold(&desk, store.clone(), true).expect("the app takes over");
    let status = call(&node, "status", json!({}));
    assert_eq!(status["data"]["mode"], "cowork", "{status}");
    let leave = call(&node, "leave", json!({}));
    assert_eq!(leave["ok"], false, "{leave}");
    assert_eq!(call(&node, "stop", json!({}))["ok"], true);
    drop(app);
    drop(seat);

    let (again, _asked) = hold(&desk, store, false).expect("the seat is free again");
    drop(again);
}
