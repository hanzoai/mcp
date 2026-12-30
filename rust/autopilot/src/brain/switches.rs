//! Switches are set to the state asked for, and what is not showing is looked
//! for.

use super::desk::{control, idle, Desk};
use super::*;
use crate::guard;
use crate::{Mode, Risk, Source, Step, Verdict};
use serde_json::json;

fn toggle(id: u64, name: &str, on: bool) -> Element {
    let mut e = control(id, Role::Check, name);
    e.value = Some(if on { "on" } else { "off" }.into());
    e
}

fn settings(elements: Vec<Element>) -> Desk {
    Desk::new("Settings", elements)
}

#[test]
fn the_wanted_state_is_read_from_the_request() {
    let mut desk = settings(vec![
        toggle(1, "Bluetooth", true),
        toggle(2, "Startup sound", true),
        toggle(3, "Tap to click", false),
        toggle(4, "Wi-Fi", true),
    ]);
    desk.check(&[
        ("Turn off Bluetooth", "press Bluetooth"),
        ("turn the startup sound off", "press Startup sound"),
        ("Enable tap to click", "press Tap to click"),
        (
            "Turn off Wi-Fi and Bluetooth",
            "press Wi-Fi / press Bluetooth",
        ),
        ("Turn off Wi-Fi and open Mail", "press Wi-Fi / open mail"),
        ("Switch to Mail", "open mail"),
        ("Turn the page", "-"),
    ]);
}

#[test]
fn a_switch_is_pressed_only_when_it_is_not_yet_as_asked() {
    settings(vec![toggle(1, "Bluetooth", true)])
        .check(&[("Turn off Bluetooth", "press Bluetooth")]);
    settings(vec![toggle(1, "Bluetooth", false)])
        .check(&[("Turn off Bluetooth", "say Bluetooth is already off.")]);
}

#[test]
fn a_switch_about_the_same_thing_is_not_the_switch() {
    settings(vec![toggle(1, "Show Bluetooth in menu bar", true)])
        .check(&[("turn off bluetooth", "-")]);
    settings(vec![toggle(1, "Allow notifications", true)])
        .check(&[("turn off messages notifications", "-")]);
    settings(vec![toggle(1, "Wi\u{2011}Fi", false)])
        .check(&[("turn on wifi", "press Wi\u{2011}Fi")]);
}

#[test]
fn what_a_model_picks_is_still_checked_for_its_state() {
    for (on, expected) in [(true, "press Play sound on startup"), (false, "say")] {
        let mut desk = settings(vec![toggle(1, "Play sound on startup", on)]);
        let _model = desk.model(json!({"id": "c1"}));
        let got = desk.think("Turn off the startup sound");
        assert!(got.starts_with(expected), "on={on}: {got}");
    }
    let mut desk = settings(vec![toggle(1, "Hide alerts", true)]);
    let _model = desk.model(json!({"id": "c1"}));
    let got = desk.think("Turn off alerts");
    assert!(idle(&got), "hiding alerts is the other sense: {got}");
}

#[test]
fn without_a_model_one_press_or_the_news_that_it_is_done() {
    settings(vec![toggle(1, "Mute", true)]).check(&[("Turn off mute", "press Mute")]);
    settings(vec![toggle(1, "Mute", false)])
        .check(&[("Turn off mute", "say Mute is already off.")]);
}

#[test]
fn a_switch_with_no_label_is_named_by_the_text_on_its_line() {
    let at = |id, name: &str, role, x, y| {
        let mut e = control(id, role, name);
        e.rect = crate::Rect { x, y, w: 40, h: 16 };
        e
    };
    let mut switch = at(4, "", Role::Check, 1900, 757);
    switch.value = Some("on".into());
    let mut desk = settings(vec![
        at(1, "Secondary click", Role::Text, 1493, 718),
        at(2, "Tap to click", Role::Text, 1493, 757),
        at(3, "Tap with one finger", Role::Text, 1493, 775),
        switch,
    ]);
    desk.check(&[("turn off tap to click", "press #4")]);
}

#[test]
fn a_box_beside_a_row_named_twice_is_ticked() {
    let at = |id, name: &str, role, x, w| {
        let mut e = control(id, role, name);
        e.rect = crate::Rect {
            x,
            y: 100,
            w,
            h: 20,
        };
        e
    };
    let mut tick = at(3, "", Role::Check, 70, 20);
    tick.value = Some("off".into());
    let mut desk = settings(vec![
        at(1, "Bravo", Role::Item, 100, 80),
        at(2, "Bravo", Role::Item, 200, 80),
        tick,
    ]);
    desk.check(&[("tick Bravo", "press #3")]);
}

#[test]
fn a_box_far_from_a_row_is_not_its_box() {
    let at = |id, name: &str, role, x, w| {
        let mut e = control(id, role, name);
        e.rect = crate::Rect {
            x,
            y: 100,
            w,
            h: 20,
        };
        e
    };
    let mut other = at(3, "", Role::Check, 600, 20);
    other.value = Some("off".into());
    let mut desk = settings(vec![at(1, "Bravo", Role::Item, 0, 200), other]);
    let said = desk.say("tick Bravo");
    assert!(!said.contains("#3"), "{said}");
}

#[test]
fn a_box_far_off_a_text_is_not_its_box() {
    let at = |id, name: &str, role, x, w| {
        let mut e = control(id, role, name);
        e.rect = crate::Rect {
            x,
            y: 100,
            w,
            h: 20,
        };
        e
    };
    let mut before = at(3, "", Role::Check, 40, 20);
    before.value = Some("off".into());
    let mut beyond = at(3, "", Role::Check, 900, 20);
    beyond.value = Some("off".into());
    for elements in [
        vec![before, at(1, "Bravo", Role::Text, 600, 80)],
        vec![
            at(1, "Bravo", Role::Text, 0, 80),
            at(2, "Charlie", Role::Text, 400, 80),
            beyond,
        ],
    ] {
        let said = settings(elements).say("tick Bravo");
        assert!(!said.contains("#3"), "{said}");
    }
}

#[test]
fn a_row_and_the_cell_in_it_under_one_name_are_one_control() {
    let row = control(1, Role::Item, "Bravo");
    let mut cell = control(2, Role::Item, "Bravo");
    cell.rect = crate::Rect {
        x: row.rect.x + 2,
        y: row.rect.y + 2,
        w: 40,
        h: 10,
    };
    let said = settings(vec![row, cell]).say("press Bravo");
    assert!(!said.starts_with("ask"), "{said}");
}

/// The first steps of a request on a screen that no step changes.
fn walk(desk: &mut Desk, request: &str) -> Vec<String> {
    let mut goal = Goal::new(request);
    let mut steps = Vec::new();
    for _ in 0..STEPS {
        match goal.next(&desk.brain, &desk.screen, &mut desk.look) {
            Ok(Next::Act(plan)) => steps.extend(plan.acts),
            Ok(Next::Say(_) | Next::Look) => {}
            _ => break,
        }
    }
    steps
        .iter()
        .map(|a| match a {
            Act::Scroll { lines, .. } if *lines > 0 => "up".into(),
            Act::Scroll { .. } => "down".into(),
            Act::Press { element } => desk
                .screen
                .elements
                .iter()
                .find(|e| e.id == *element)
                .map_or_else(String::new, |e| e.name.clone()),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn what_is_above_is_looked_for_at_the_end_of_a_list() {
    // At the end of a list: nothing moves when it is scrolled down.
    let mut desk = settings(vec![control(1, Role::Item, "Printers")]);
    let steps = walk(&mut desk, "press trackpad");
    assert!(
        steps.first().is_some_and(|s| s == "down") && steps.iter().any(|s| s == "up"),
        "{steps:?}"
    );
}

#[test]
fn looking_around_ends_and_is_only_for_what_can_be_found() {
    let list = || {
        settings(vec![
            control(1, Role::Item, "A"),
            control(2, Role::Item, "B"),
        ])
    };
    let steps = walk(&mut list(), "press trackpad");
    assert!(!steps.is_empty() && steps.len() <= 6, "{steps:?}");
    assert_eq!(walk(&mut list(), "Export this to a spreadsheet").len(), 0);
    assert_eq!(walk(&mut list(), "Open it").len(), 0);
}

#[test]
fn a_pick_after_only_looking_around_is_no_surer_than_a_first_one() {
    let mut desk = settings(vec![control(1, Role::Item, "Mouse")]);
    let _model = desk.model(json!({"id": "none"}));
    let got = desk.think("Open the Trackpad settings");
    assert!(idle(&got), "{got}");
}

/// Whether Autopilot waits before this step on this desk.
fn waits(desk: &Desk, acts: Vec<Act>, asked: &str) -> bool {
    let step = Step {
        id: 1,
        acts,
        target: String::new(),
        terminal: None,
        why: String::new(),
        risk: Risk::Read,
        source: Source::Rule,
    };
    let context = guard::Context {
        elements: desk.screen.elements.clone(),
        asked: asked.into(),
        own: 4242,
        ..guard::Context::default()
    };
    !matches!(guard::judge(Mode::Autopilot, &step, &context), Verdict::Run)
}

#[test]
fn a_list_is_loaded_further_and_closing_is_not_opening() {
    let mut desk = settings(vec![
        control(1, Role::Link, "Dark mode flickers"),
        control(2, Role::Button, "Load more"),
    ]);
    let steps = walk(&mut desk, "Open the issue about the crash on launch");
    assert_eq!(
        steps.first().map(String::as_str),
        Some("Load more"),
        "{steps:?}"
    );
    // Closing can be undone; discarding cannot.
    for (request, name, held) in [
        (
            "Open the issue about the crash on launch",
            "Close issue",
            false,
        ),
        ("Look at the draft", "Discard draft", true),
    ] {
        let desk = settings(vec![control(1, Role::Button, name)]);
        let press = vec![Act::Press { element: 1 }];
        assert_eq!(waits(&desk, press, request), held, "{name} for {request:?}");
    }
}

#[test]
fn a_slider_is_set_to_the_number_asked_for() {
    let slider = |id: u64, name: &str, value: &str| {
        let mut e = control(id, Role::Slider, name);
        e.value = Some(value.into());
        e
    };
    settings(vec![
        slider(1, "Volume", "75"),
        slider(2, "Brightness", "0.75"),
        slider(3, "Balance", "1"),
    ])
    .check(&[
        ("set the volume to 40", "set Volume to 40"),
        ("Set volume to 40%", "set Volume to 40"),
        ("change the brightness to 40%", "set Brightness to 0.4"),
        ("set the brightness to 0.4", "set Brightness to 0.4"),
        ("set the balance to 50%", "set Balance to 0.5"),
        ("set the volume to 75", "say Volume: 75"),
        ("set the volume to quiet", "say"),
    ]);
}
