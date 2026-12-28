//! What the `computer` tool does itself and what it hands to the holder of the
//! seat, on a router of this test's own. Nothing here sends input.

#![cfg(unix)]

use hanzo_mcp::tools::{ComputerTool, ComputerToolArgs};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};
use zapd::frame::{self, Descriptor, Frame};

/// How long anything here may take before the test says it is stuck.
const HUNG: Duration = Duration::from_secs(60);

fn next(stream: &mut impl Read) -> std::io::Result<Frame> {
    let mut head = [0; 4];
    stream.read_exact(&mut head)?;
    let mut body = vec![0; u32::from_le_bytes(head) as usize];
    stream.read_exact(&mut body)?;
    let whole = [head.to_vec(), body].concat();
    Ok(zapd::block_on(Frame::read(&mut whole.as_slice()))?.expect("a frame"))
}

/// A stand-in holder of the seat: says what it was asked and answers it.
fn hold() -> Receiver<String> {
    let started = Instant::now();
    let mut stream = loop {
        match UnixStream::connect(zapd::socket_path()) {
            Ok(stream) => break stream,
            Err(e) => assert!(started.elapsed() < HUNG, "no router: {e}"),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let hello = Frame::new(
        frame::HELLO,
        "desktop/computer",
        "",
        frame::encode_hello(&Descriptor {
            role: frame::ROLE_PROVIDER,
            brand: "hanzo".into(),
            caps: Vec::new(),
            attrs: Vec::new(),
        }),
    );
    stream.write_all(&hello.encode()).expect("hello");
    while next(&mut stream).expect("welcome").typ != frame::WELCOME {}
    let (asked, heard) = channel();
    std::thread::spawn(move || {
        while let Ok(f) = next(&mut stream) {
            if f.typ != frame::ROUTE {
                continue;
            }
            // u16 length, then the action.
            let n = u16::from_le_bytes([f.payload[0], f.payload[1]]) as usize;
            let action = String::from_utf8_lossy(&f.payload[2..2 + n]).into_owned();
            let answer = json!({"ok": true, "data": {"seat": action}, "error": null});
            let response = Frame::new(frame::RESPONSE, "", f.from, answer.to_string().into_bytes());
            let _ = asked.send(action);
            if stream.write_all(&response.encode()).is_err() {
                break;
            }
        }
    });
    heard
}

async fn run(tool: &mut ComputerTool, action: &str) -> Result<Value, String> {
    let args: ComputerToolArgs =
        serde_json::from_value(json!({"action": action, "text": "hello"})).expect("arguments");
    let answer = tool.execute(args).await.map_err(|e| e.to_string())?;
    Ok(serde_json::from_str(&answer).expect("JSON"))
}

#[test]
fn a_seat_action_goes_to_the_holder_and_the_rest_are_done_here() {
    // Short, so that a socket under it has a name the system takes.
    let home = tempfile::tempdir_in("/tmp").unwrap();
    // Before any thread of this process exists: the only test in this file.
    std::env::set_var("HOME", home.path());
    std::env::set_var("XDG_RUNTIME_DIR", home.path());
    zapd::embed();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut tool = ComputerTool::new();

    // Nobody has the seat.
    let refused = runtime.block_on(run(&mut tool, "ask")).unwrap_err();
    assert!(
        refused.contains("nothing has this computer's seat"),
        "{refused}"
    );
    let here = runtime.block_on(run(&mut tool, "info")).expect("info");
    assert!(here["platform"].is_object(), "{here}");

    // Somebody does.
    let heard = hold();
    for action in ["ask", "status", "history"] {
        let given = runtime.block_on(run(&mut tool, action)).expect(action);
        assert_eq!(given, json!({"seat": action}));
        assert_eq!(heard.recv_timeout(HUNG).expect("asked"), action);
    }
    let here = runtime.block_on(run(&mut tool, "info")).expect("info");
    assert!(here["platform"].is_object(), "{here}");
    assert!(heard.try_recv().is_err(), "`info` went to the holder");
}
