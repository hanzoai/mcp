//! Which keys and controls wait for the person.

use super::*;
use crate::{Rect, Source};

/// Whether Autopilot, the freest mode, waits before doing `act` in `app`.
fn waits(app: &str, elements: Vec<Element>, act: Act) -> bool {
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
        elements,
        own: 4242,
        ..Context::default()
    };
    !matches!(judge(Mode::Autopilot, &step, &context), Verdict::Run)
}

#[test]
fn keys_that_lose_something_wait() {
    let rows: &[(&str, &str, bool)] = &[
        ("cmd+q", "Safari", true),
        ("cmd+w", "Safari", true),
        ("cmd+delete", "Safari", true),
        ("cmd+shift+delete", "Safari", true),
        ("cmd+t", "Safari", false),
        ("cmd+return", "Mail", true),
        ("cmd+return", "Microsoft Outlook", true),
        ("return", "Microsoft Teams", true),
        // A return anywhere can send a form, so it waits everywhere.
        ("cmd+return", "Safari", true),
    ];
    let mut wrong = Vec::new();
    for (chord, app, expected) in rows {
        let keys = Act::Keys {
            chord: chord.split('+').map(str::to_string).collect(),
        };
        if waits(app, Vec::new(), keys) != *expected {
            wrong.push(format!("{chord} in {app}: waits should be {expected}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn controls_of_the_system_that_commit_wait() {
    let rows: &[(Role, &str, bool)] = &[
        (Role::Button, "Trash", true),
        // An item of the menu bar's status area.
        (Role::Menu, "Status", true),
        // An item of the dock.
        (Role::Item, "Finder", true),
        (Role::Button, "Search", false),
    ];
    let mut wrong = Vec::new();
    for (role, name, expected) in rows {
        let element = Element {
            id: 1,
            role: *role,
            name: (*name).into(),
            value: None,
            rect: Rect {
                x: 1200,
                y: 0,
                w: 40,
                h: 20,
            },
            window: 1,
            pid: 100,
            enabled: true,
            focused: false,
            showing: true,
            secret: false,
            on: None,
            within: Vec::new(),
        };
        let press = Act::Press { element: 1 };
        if waits("Finder", vec![element], press) != *expected {
            wrong.push(format!("{name}: waits should be {expected}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

fn button(role: Role, name: &str) -> Element {
    Element {
        id: 1,
        role,
        name: name.into(),
        value: None,
        rect: Rect {
            x: 1200,
            y: 0,
            w: 40,
            h: 20,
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

#[test]
fn a_status_item_nobody_named_is_not_pressed_unasked() {
    let center = button(Role::Menu, "Control Center");
    assert!(waits("Safari", vec![center], Act::Press { element: 1 }));
}

#[test]
fn sharing_waits_for_the_person() {
    let share = button(Role::Button, "Share");
    assert!(waits("Safari", vec![share], Act::Press { element: 1 }));
}

#[test]
fn quitting_waits_and_the_next_tab_does_not() {
    let keys = |chord: &str| Act::Keys {
        chord: chord.split('+').map(str::to_string).collect(),
    };
    // Quitting an application can lose work, asked for or not.
    assert!(waits("Calculator", Vec::new(), keys("cmd+q")));
    assert!(!waits("Safari", Vec::new(), keys("cmd+w")));
    assert!(!waits("Safari", Vec::new(), keys("cmd+t")));
}

#[test]
fn defaults_permissions_and_installs_wait_when_nobody_named_them() {
    for label in [
        "Set as Default",
        "Make Default…",
        "Use “Safari”",
        "Allow",
        "Always Allow",
        "Install",
    ] {
        let control = button(Role::Button, label);
        assert!(
            waits("Safari", vec![control], Act::Press { element: 1 }),
            "{label}"
        );
    }
}
