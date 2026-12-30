//! An act is carried through: done only once what it was for is seen, and not
//! given up on while there is another way.

use super::*;

/// Whether the last act was a scroll.
fn scrolled(f: &Fake) -> bool {
    matches!(f.desk().sent.last(), Some(Act::Scroll { .. }))
}

fn show(f: &Fake, value: Option<String>) {
    if let Some(e) = f.desk().element(DISPLAY) {
        e.value = value;
    }
}

/// The row under the pointer lights up once the pointer is over the list.
fn hover(f: &Fake) {
    let moved = matches!(f.desk().sent.last(), Some(Act::Move { .. }));
    if moved || scrolled(f) {
        show(f, Some("lit".into()));
    }
}

/// The end of a list glows while it is pushed, past the moment a scroll has to
/// show, and then is as it was.
fn glow(f: &Fake) {
    if !scrolled(f) {
        return;
    }
    show(f, Some("glow".into()));
    let desk = f.clone();
    std::thread::spawn(move || {
        for n in 0..200 {
            std::thread::sleep(Duration::from_millis(2));
            show(&desk, Some(format!("glow {n}")));
        }
        show(&desk, None);
    });
}

fn still(then: fn(&Fake), settle: Duration) {
    let mut d = desk();
    d.deaf = true;
    d.then = Some(then);
    let r = paced(d, Mode::Autopilot, NONE, settle);
    let events = r.say("scroll down");
    assert_eq!(done(&events), Some(false), "{events:?}");
}

#[test]
fn what_lights_up_under_the_pointer_is_not_the_page_moving() {
    still(hover, Duration::from_millis(200));
}

#[test]
fn a_glow_at_the_end_of_a_list_is_not_the_page_moving() {
    still(glow, Duration::from_secs(1));
}

#[test]
fn a_place_outside_the_controls_window_is_not_covered() {
    let mut d = desk();
    d.windows[0].rect.x = 500;
    d.windows.insert(0, window(2, "music", false));
    let r = rig(d, Mode::Autopilot);
    r.say("press 7");
    assert_eq!(r.sent(), [press(digit(7))]);
}

const SAVE: u64 = 40;

fn saving() -> Desk {
    let mut d = desk();
    d.elements
        .push(control(SAVE, Role::Button, "Save As…", 100, 100));
    d
}

/// The dialog's field appears.
fn dialog(f: &Fake) {
    let mut d = f.desk();
    d.elements
        .push(control(SAVE + 1, Role::Field, "Name", 100, 140));
}

#[test]
fn a_command_that_asks_for_more_is_done_once_something_opens() {
    for opens in [false, true] {
        let mut d = saving();
        d.then = opens.then_some(dialog as fn(&Fake));
        let r = rig(d, Mode::Autopilot);
        let events = r.say("press save as");
        assert_eq!(done(&events), Some(opens), "{events:?}");
    }
}

/// Waits for a model to be asked.
fn asked(stub: &Stub) {
    let start = std::time::Instant::now();
    while model_calls(stub) == 0 {
        assert!(start.elapsed() < HUNG, "no model was asked");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_press_that_does_nothing_goes_to_the_model() {
    let stub = first_choice();
    let mut d = desk();
    d.deaf = true;
    let r = start(d, Mode::Autopilot, &stub.url);
    r.say("press 7");
    asked(&stub);
}

#[test]
fn a_disabled_control_goes_to_the_model() {
    let stub = first_choice();
    let mut d = desk();
    if let Some(e) = d.element(digit(7)) {
        e.enabled = false;
    }
    let r = start(d, Mode::Autopilot, &stub.url);
    r.say("press 7");
    asked(&stub);
}

/// Waits for this many acts.
fn acts(r: &Rig, count: usize) {
    let start = std::time::Instant::now();
    while r.sent().len() < count {
        assert!(start.elapsed() < HUNG, "{:?}", r.sent());
        std::thread::sleep(Duration::from_millis(10));
    }
}

const FIRST: u64 = 50;
const SECOND: u64 = 51;

/// Only the second button does anything.
fn second(f: &Fake) {
    if matches!(f.desk().sent.last(), Some(Act::Press { element: SECOND })) {
        show(f, Some("editing".into()));
    }
}

#[test]
fn the_other_button_of_the_name_is_tried_when_the_first_does_nothing() {
    let mut d = desk();
    d.elements
        .push(control(FIRST, Role::Button, "Edit", 100, 100));
    d.elements
        .push(control(SECOND, Role::Button, "Edit", 200, 100));
    d.deaf = true;
    d.then = Some(second);
    let r = rig(d, Mode::Autopilot);
    r.pilot.ask("press Edit");
    acts(&r, 2);
    let events = r.heard();
    assert_eq!(r.sent(), [press(FIRST), press(SECOND)]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Ran { ok: true, .. })),
        "{events:?}"
    );
}

const BOX: u64 = 60;

/// Something else on the screen changes, and the box stays as it was.
fn elsewhere(f: &Fake) {
    show(f, Some("12:01".into()));
}

#[test]
fn a_box_that_stays_as_it_was_is_not_ticked_by_a_change_elsewhere() {
    let mut d = desk();
    let mut bravo = control(BOX, Role::Check, "Bravo", 100, 100);
    bravo.on = Some(false);
    d.elements.push(bravo);
    d.deaf = true;
    d.then = Some(elsewhere);
    let r = rig(d, Mode::Autopilot);
    let events = r.say("press Bravo");
    assert_eq!(done(&events), Some(false), "{events:?}");
}

#[test]
fn what_cannot_be_taken_back_is_not_tried_again() {
    let stub = first_choice();
    let mut d = desk();
    d.elements
        .push(control(FIRST, Role::Button, "Send", 100, 100));
    d.deaf = true;
    let r = start(d, Mode::Autopilot, &stub.url);
    r.say("press Send");
    let step = r.held().step.id;
    let events = r.give(step, true, false);
    let said = replies(&events);
    assert!(
        said.iter().any(|t| t.contains("not confirmed")),
        "{events:?}"
    );
    assert_eq!(r.sent(), [press(FIRST)]);
    assert_eq!(model_calls(&stub), 0);
}

/// The find shortcut brings up an empty box.
fn finder(f: &Fake) {
    let mut d = f.desk();
    if matches!(d.sent.last(), Some(Act::Keys { .. } | Act::Press { .. })) {
        let mut found = control(FIRST, Role::Field, "", 100, 140);
        (found.focused, found.value) = (true, Some(String::new()));
        d.elements.push(found);
    }
}

#[test]
fn text_looked_for_is_typed_only_into_a_find_box() {
    for comes in [false, true] {
        let mut d = desk();
        d.then = comes.then_some(finder as fn(&Fake));
        let r = rig(d, Mode::Autopilot);
        r.say("find pizza");
        acts(&r, if comes { 2 } else { 1 });
        r.heard();
        assert_eq!(r.sent().contains(&typed("pizza")), comes, "{:?}", r.sent());
    }
}

/// A press brings up something that is no find box.
fn banner(f: &Fake) {
    let mut d = f.desk();
    if matches!(d.sent.last(), Some(Act::Press { .. })) {
        d.elements
            .push(control(FIRST, Role::Text, "Draft saved", 100, 140));
    }
}

#[test]
fn a_menus_find_command_waits_for_its_box_too() {
    for comes in [false, true] {
        let mut d = desk();
        let mut find = control(SAVE, Role::Item, "Find", 0, 0);
        find.showing = false;
        d.elements.push(find);
        d.then = Some(if comes { finder } else { banner });
        let r = rig(d, Mode::Autopilot);
        r.say("find pizza");
        acts(&r, if comes { 2 } else { 1 });
        r.heard();
        assert_eq!(r.sent().contains(&typed("pizza")), comes, "{:?}", r.sent());
    }
}

#[test]
fn an_act_that_gets_no_reply_is_not_tried_again() {
    let mut d = desk();
    d.elements
        .push(control(SAVE, Role::Button, "Save", 100, 100));
    d.lost = true;
    let r = rig(d, Mode::Autopilot);
    let events = r.say("press Save");
    let said = replies(&events);
    assert!(
        said.iter().any(|t| t.contains("not confirmed")),
        "{events:?}"
    );
    assert_eq!(r.sent(), [press(SAVE)]);
}

#[test]
fn a_row_that_asks_for_more_is_done_once_something_opens() {
    let mut d = desk();
    d.elements
        .push(control(SAVE, Role::Item, "Save As…", 100, 100));
    let r = rig(d, Mode::Autopilot);
    let events = r.say("press save as");
    assert!(
        matches!(r.sent()[..], [Act::Click { .. }]),
        "{:?}",
        r.sent()
    );
    assert_eq!(done(&events), Some(false), "{events:?}");
}

#[test]
fn a_nameless_box_the_keyboard_came_to_is_a_find_box_whatever_it_holds() {
    let mut e = control(FIRST, Role::Field, "", 100, 140);
    (e.focused, e.value) = (true, Some("pasta".into()));
    assert!(crate::brain::search_box(&e, None));
    assert!(!crate::brain::search_box(&e, Some(FIRST)));
}
