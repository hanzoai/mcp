//! Where a step lands: bare points, the dock, terminals by any name, and
//! addresses that are not the web's.

use super::*;
use crate::{Rect, Source};

fn element(role: Role, name: &str) -> Element {
    Element {
        id: 1,
        role,
        name: name.into(),
        value: None,
        rect: Rect {
            x: 300,
            y: 1100,
            w: 80,
            h: 24,
        },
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

/// Whether Autopilot, the freest mode, waits before `act` in `app`.
fn waits(app: &str, element: Element, asked: &str, act: Act) -> bool {
    let step = Step {
        id: 1,
        acts: vec![act],
        target: app.into(),
        terminal: None,
        why: String::new(),
        risk: Risk::Read,
        source: Source::Rule,
    };
    let context = Context {
        window: Some(Window {
            id: 1,
            pid: 100,
            app: app.into(),
            title: app.into(),
            rect: Rect {
                x: 0,
                y: 0,
                w: 2560,
                h: 1440,
            },
            focused: true,
        }),
        elements: vec![element],
        asked: asked.into(),
        own: 4242,
        ..Context::default()
    };
    !matches!(judge(Mode::Autopilot, &step, &context), Verdict::Run)
}

fn open(target: &str) -> bool {
    waits(
        "Safari",
        element(Role::Button, "Next"),
        "",
        Act::Open {
            target: target.into(),
        },
    )
}

#[test]
fn only_web_addresses_open_unasked() {
    for target in ["javascript:alert(1)", "file:///etc/passwd"] {
        assert!(open(target), "{target}");
    }
    for target in ["https://example.com", "http://127.0.0.1:8765/"] {
        assert!(!open(target), "{target}");
    }
}

#[test]
fn an_edge_of_a_screen_holds_only_what_is_there() {
    let press = || Act::Press { element: 1 };
    let search = element(Role::Button, "Search");
    assert!(!waits("Safari", search, "click there", press()));
    let file = element(Role::Menu, "File");
    assert!(!waits("Safari", file, "click there", press()));
    let mail = element(Role::Item, "Mail");
    assert!(waits("Safari", mail, "click there", press()));
    let delete = element(Role::Button, "Delete");
    assert!(waits("Safari", delete, "click there", press()));
}

#[test]
fn pointing_never_waits() {
    let act = Act::Move { x: 1, y: 1 };
    assert!(!waits(
        "Finder",
        element(Role::Button, "Save"),
        "point at Save",
        act
    ));
}

#[test]
fn a_box_holds_its_near_edges_and_not_its_far_ones() {
    let screen = Rect {
        x: 100,
        y: 50,
        w: 200,
        h: 100,
    };
    assert!(screen.holds(100, 50));
    assert!(!screen.holds(300, 50));
}

#[test]
fn a_terminal_is_known_by_its_text_whatever_the_application_is_called() {
    for app in ["Терминал", "ターミナル", "Pääte", "Renamed"] {
        let mut prompt = element(Role::Terminal, "shell");
        prompt.focused = true;
        let text = Act::Type { text: "ls".into() };
        assert!(waits(app, prompt.clone(), "go on", text), "{app}");
        let enter = Act::Keys {
            chord: vec!["return".into()],
        };
        assert!(waits(app, prompt, "go on", enter), "{app}");
    }
}

#[test]
fn return_in_a_mail_or_message_application_waits_by_any_name() {
    for app in ["Почта", "メール", "Nachrichten", "Messaggi"] {
        for chord in [
            vec!["return".to_string()],
            vec!["cmd".into(), "return".into()],
        ] {
            let keys = Act::Keys { chord };
            assert!(
                waits(app, element(Role::Field, "Message"), "go on", keys),
                "{app}"
            );
        }
    }
}

#[test]
fn confirming_buttons_wait() {
    for (label, asked) in [("OK", "Delete this"), ("Submit", "click Submit")] {
        let button = element(Role::Button, label);
        assert!(
            waits("Safari", button, asked, Act::Press { element: 1 }),
            "{label}"
        );
    }
}

#[test]
fn deleting_and_making_something_new_wait_when_nobody_asked() {
    for label in ["Delete", "New Folder"] {
        let button = element(Role::Button, label);
        let asked = "give the plan a thumbs up";
        assert!(
            waits("Safari", button, asked, Act::Press { element: 1 }),
            "{label}"
        );
    }
}
