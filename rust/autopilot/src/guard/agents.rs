//! What another program's step waits for, and the applications it is kept out
//! of. The words are those of the reference's cases; see the licence notice.

use super::*;
use crate::{Rect, Source};

fn element(role: Role, name: &str) -> Element {
    Element {
        id: 1,
        role,
        name: name.into(),
        value: None,
        rect: Rect {
            x: 10,
            y: 100,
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

/// What another program's `act` in `app` comes to in Autopilot.
fn verdict(app: &str, element: Element, act: Act) -> Verdict {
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
                w: 1440,
                h: 900,
            },
            focused: true,
        }),
        elements: vec![element],
        own: 4242,
        by: Caller::Agent {
            name: "helper".into(),
        },
        ..Context::default()
    };
    judge(Mode::Autopilot, &step, &context)
}

fn waits(app: &str, element: Element, act: Act) -> bool {
    !matches!(verdict(app, element, act), Verdict::Run)
}

fn keys(chord: &str) -> Act {
    Act::Keys {
        chord: chord.split('+').map(str::to_string).collect(),
    }
}

fn text(text: &str) -> Act {
    Act::Type { text: text.into() }
}

fn focused(role: Role, name: &str) -> Element {
    Element {
        focused: true,
        ..element(role, name)
    }
}

fn none(wrong: Vec<String>) {
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn what_gives_a_permission_or_buys_waits() {
    let mut wrong = Vec::new();
    for (role, label, expected) in [
        (Role::Button, "Allow", true),
        (Role::Button, "Accept all", true),
        (Role::Link, "Allow cookies", true),
        (Role::Button, "Authorize App", true),
        (Role::Button, "Buy now", true),
        (Role::Button, "Deny", false),
        (Role::Button, "Search", false),
        (Role::Button, "Next", false),
    ] {
        if waits("Safari", element(role, label), Act::Press { element: 1 }) != expected {
            wrong.push(format!("{label:?}: waits should be {expected}"));
        }
    }
    // Ours is stricter than the reference where the word stands in a refusal
    // or a title.
    for (role, label) in [
        (Role::Button, "Don’t Allow"),
        (Role::Link, "How to grant access"),
    ] {
        assert!(
            waits("Safari", element(role, label), Act::Press { element: 1 }),
            "{label}"
        );
    }
    none(wrong);
}

#[test]
fn a_key_that_presses_such_a_button_waits() {
    let mut wrong = Vec::new();
    for (role, label, expected) in [
        (Role::Button, "Send", true),
        (Role::Button, "Allow", true),
        (Role::Button, "", true),
        (Role::Button, "Next", false),
        (Role::Field, "Name", false),
    ] {
        if waits("Safari", focused(role, label), keys("space")) != expected {
            wrong.push(format!(
                "space on {role:?} {label:?}: waits should be {expected}"
            ));
        }
    }
    none(wrong);
}

#[test]
fn a_line_break_can_send_in_a_chat_and_not_in_a_document() {
    let field = || focused(Role::Field, "Message");
    assert!(waits("Slack", field(), text("hi\n")));
    assert!(!waits("Slack", field(), text("hi")));
    assert!(!waits("TextEdit", field(), text("one\ntwo")));
}

#[test]
fn text_has_no_keys_hidden_in_it() {
    let field = || focused(Role::Field, "Note");
    assert!(!waits("Notes", field(), text("a\nb c")));
    // Ours is stricter than the reference: a tab leaves the field.
    assert!(waits("Notes", field(), text("a\tb")));
    let mut wrong = Vec::new();
    for hidden in ["a\r", "\u{3}", "\u{1b}"] {
        if !waits("Notes", field(), text(hidden)) {
            wrong.push(format!("{hidden:?} is typed unasked"));
        }
    }
    none(wrong);
}

#[test]
fn keys_that_leave_the_application_are_not_an_agents() {
    let field = || element(Role::Field, "Note");
    let mut wrong = Vec::new();
    for chord in ["cmd+space", "ctrl+space", "cmd+tab", "cmd+shift+tab"] {
        if !waits("Notes", field(), keys(chord)) {
            wrong.push(format!("{chord} runs"));
        }
    }
    for chord in ["space", "tab", "return", "cmd+t", "cmd+shift+z", "ctrl+tab"] {
        if waits("Notes", field(), keys(chord)) {
            wrong.push(format!("{chord} waits"));
        }
    }
    none(wrong);
}

#[test]
fn a_terminal_is_one_by_each_of_its_names() {
    none(
        ["Terminal", "iTerm2", "Warp", "kitty", "Alacritty"]
            .iter()
            .filter(|app| !screen::terminal(&window(app)))
            .map(|app| format!("{app} is not known as a terminal"))
            .collect(),
    );
}

fn window(app: &str) -> Window {
    Window {
        id: 1,
        pid: 100,
        app: app.into(),
        title: app.into(),
        rect: Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
        focused: true,
    }
}

#[test]
fn an_agent_is_kept_out_of_password_managers() {
    let mut wrong = Vec::new();
    for app in [
        "Proton Pass",
        "Strongbox",
        "Strongbox Pro",
        "Strongbox Zero",
        "1Password",
        "1Password 7",
        "Bitwarden",
        "KeePassXC",
    ] {
        let item = element(Role::Item, "Bank");
        if !waits(app, item, Act::Press { element: 1 }) {
            wrong.push(format!("an agent works {app} unasked"));
        }
    }
    none(wrong);
}

#[test]
fn ordinary_applications_stay_open_to_an_agent() {
    for app in ["Proton Mail", "Notes", "Safari"] {
        let next = element(Role::Button, "Next");
        assert!(!waits(app, next, Act::Press { element: 1 }), "{app}");
    }
}

#[test]
fn a_controls_words_are_matched_whole() {
    let mut wrong = Vec::new();
    for (label, expected) in [
        ("Delete this page", true),
        ("Submit order", true),
        ("Empty Trash", true),
        ("Reset the form", true),
        ("Submit", true),
        ("Post this reply", true),
        ("Sign out of Safari", true),
        ("Postpone the meeting", false),
        ("Ordering takes time", false),
        ("Sending feedback", false),
        ("Postage due", false),
    ] {
        let button = element(Role::Button, label);
        if waits("Safari", button, Act::Press { element: 1 }) != expected {
            wrong.push(format!("{label:?}: waits should be {expected}"));
        }
    }
    none(wrong);
}
