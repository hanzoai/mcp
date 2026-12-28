use super::*;
use crate::{Source, Step};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

/// A session bus of the test's own.
struct Bus(Child, String);

impl Bus {
    fn start() -> Bus {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus(child, address.trim().to_string())
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Server {
    /// The button to press, if any.
    press: Option<&'static str>,
    can: Vec<String>,
    shown: Sender<(String, String, Vec<String>)>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    fn get_capabilities(&self) -> Vec<String> {
        self.can.clone()
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        _app: String,
        _replaces: u32,
        _icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        _hints: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        _timeout: i32,
        #[zbus(signal_emitter)] signals: zbus::object_server::SignalEmitter<'_>,
    ) -> u32 {
        let _ = self.shown.send((summary, body, actions));
        if let Some(key) = self.press {
            Server::action_invoked(&signals, 7, key).await.unwrap();
        }
        7
    }

    fn close_notification(&self, _id: u32) {}

    #[zbus(signal)]
    async fn action_invoked(
        signals: &zbus::object_server::SignalEmitter<'_>,
        id: u32,
        key: &str,
    ) -> zbus::Result<()>;
}

fn serve(bus: &Bus, server: Server) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(bus.1.as_str())
        .unwrap()
        .name("org.freedesktop.Notifications")
        .unwrap()
        .serve_at("/org/freedesktop/Notifications", server)
        .unwrap()
        .build()
        .unwrap()
}

fn put(
    press: Option<&'static str>,
    can: &[&str],
    always: bool,
    wait: u64,
) -> Result<Answer, String> {
    let bus = Bus::start();
    let (shown, _seen) = channel();
    let _server = serve(
        &bus,
        Server {
            press,
            can: can.iter().map(|c| c.to_string()).collect(),
            shown,
        },
    );
    let (said, heard) = channel();
    linux::ask_for(
        Some(bus.1.clone()),
        "Allow it?".into(),
        "press enter".into(),
        always,
        Duration::from_millis(wait),
        Reply::new(move |a| said.send(a).unwrap()),
    )?;
    heard
        .recv_timeout(Duration::from_secs(5))
        .map_err(|e| e.to_string())
}

#[test]
fn the_button_pressed_is_the_answer() {
    let can = ["actions", "body"];
    assert_eq!(put(Some("once"), &can, true, 2000), Ok(Answer::Once));
    assert_eq!(put(Some("always"), &can, true, 2000), Ok(Answer::Always));
    assert_eq!(put(Some("no"), &can, true, 2000), Ok(Answer::No));
    // A button that was not offered is not a yes.
    assert_eq!(put(Some("always"), &can, false, 2000), Ok(Answer::No));
    assert_eq!(put(None, &can, true, 100), Ok(Answer::Silence));
}

#[test]
fn a_desktop_that_cannot_ask_says_so() {
    let without = put(None, &["body"], false, 100).unwrap_err();
    assert!(without.contains("cannot be shown"), "{without}");
    let bus = Bus::start();
    let none = linux::ask_for(
        Some(bus.1.clone()),
        "Allow it?".into(),
        "press enter".into(),
        false,
        Duration::from_millis(100),
        Reply::new(|_| panic!("nothing was shown")),
    )
    .unwrap_err();
    assert!(none.contains("cannot be shown"), "{none}");
}

#[test]
fn the_question_names_who_where_and_what() {
    let step = |acts| Step {
        id: 1,
        acts,
        target: "Notes".into(),
        terminal: None,
        why: "the person asked for this".into(),
        risk: Risk::Final,
        source: Source::Rule,
    };
    let question = |acts| Question {
        caller: Caller::Agent {
            name: "cli/box/p1".into(),
        },
        app: "Notes".into(),
        pending: Pending {
            app: "Notes".into(),
            step: step(acts),
            reason: String::new(),
            grant: None,
        },
    };
    let (title, body) = words(&question(vec![Act::Type {
        text: "a\nb\u{202e}".into(),
    }]))
    .unwrap();
    assert_eq!(title, "Allow another program to act in Notes?");
    assert_eq!(
        body,
        "It calls itself cli/box/p1.\nNotes\ntype \"a\\u{a}b\\u{202e}\"\nThis may not be undone."
    );
    assert!(words(&question(vec![Act::Type {
        text: "x".repeat(400),
    }]))
    .is_err());
}
