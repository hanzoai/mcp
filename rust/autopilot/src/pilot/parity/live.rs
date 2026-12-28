//! Acting on a live desktop: what is sent, what stops it, what the person's own
//! hands do to it.

use super::*;
use crate::memory::Store;
use std::time::Instant;

/// The person touches the computer now.
fn touch(fake: &Fake) {
    fake.desk().touched = Some(Instant::now());
}

#[test]
fn a_row_is_clicked_not_pressed() {
    let mut d = desk();
    d.elements
        .push(control(50, Role::Item, "Receipts", 100, 100));
    let r = rig(d, Mode::Autopilot);
    r.say("click Receipts");
    assert!(
        matches!(r.sent()[..], [Act::Click { .. }]),
        "{:?}",
        r.sent()
    );
}

/// What the pilot starts in runs a step once the person allows it.
#[test]
fn the_starting_mode_acts_on_a_yes() {
    let r = rig(desk(), Mode::default());
    r.say("press 7");
    let held = r.held();
    r.give(held.step.id, true, false);
    assert_eq!(r.sent(), [press(digit(7))]);
}

#[test]
fn stop_leaves_the_mode_as_it_was() {
    let r = rig(desk(), Mode::Cowork);
    r.pilot.stop();
    r.pilot.stop();
    r.heard();
    assert_eq!(r.pilot.mode(), Mode::Cowork);
}

#[test]
fn a_spoken_stop_drops_the_step_that_waits() {
    for word in ["Stop.", "停止。", "멈춰"] {
        let r = rig(desk(), Mode::Cowork);
        r.say("press Move to Trash");
        r.held();
        r.say(word);
        assert!(r.pending().is_empty(), "\"{word}\"");
        assert!(r.sent().is_empty(), "\"{word}\"");
    }
}

#[test]
fn a_new_request_replaces_the_one_that_waits() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("press Move to Trash");
    r.held();
    r.say("press 7");
    assert_eq!(r.sent(), [press(digit(7))]);
    assert!(r.pending().is_empty(), "{:?}", r.pending());
}

#[test]
fn input_between_the_yes_and_the_act_keeps_the_act_for_later() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press 7");
    let held = r.held();
    r.desk.desk().slow_look = Duration::from_millis(500);
    r.desk.desk().idle = Some(Duration::ZERO);
    r.give(held.step.id, true, false);
    assert!(r.sent().is_empty(), "nothing while the person is at it");
    {
        let mut d = r.desk.desk();
        d.slow_look = Duration::ZERO;
        d.idle = Some(Duration::from_secs(3600));
    }
    let held = r.held();
    r.give(held.step.id, true, false);
    assert_eq!(r.sent(), [press(digit(7))]);
}

/// A mouse that trembles under a resting hand is not the person taking over.
#[test]
fn a_drifting_pointer_does_not_pause_the_work() {
    let mut d = desk();
    d.slow = Duration::from_millis(400);
    d.pointer = (100, 100);
    d.then = Some(|fake| {
        let mut d = fake.desk();
        d.pointer.0 += 1;
        d.touched = Some(Instant::now());
    });
    let r = rig(d, Mode::Autopilot);
    r.say("press 1 then press 7");
    assert_eq!(r.sent(), [press(digit(1)), press(digit(7))]);
}

#[test]
fn input_long_after_the_yes_takes_over() {
    let mut d = desk();
    d.slow = Duration::from_millis(400);
    d.then = Some(touch);
    let r = rig(d, Mode::Cowork);
    r.say("add 2 and 2");
    r.give(r.held().step.id, true, false);
    assert_eq!(r.sent(), [press(digit(2))], "one act, then it waits");
}

#[test]
fn the_click_that_said_yes_is_no_takeover() {
    let r = rig(desk(), Mode::Cowork);
    r.say("add 2 and 2");
    let held = r.held();
    r.pilot.answer(held.step.id, true, false);
    // The button comes up and the mouse moves off it.
    touch(&r.desk);
    r.heard();
    assert_eq!(
        r.sent(),
        [press(digit(2)), press(PLUS), press(digit(2)), press(EQUALS)]
    );
}

#[test]
fn a_new_click_right_after_the_yes_takes_over() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press 7");
    let held = r.held();
    r.desk.desk().slow_look = Duration::from_millis(250);
    r.pilot.answer(held.step.id, true, false);
    std::thread::sleep(Duration::from_millis(100));
    touch(&r.desk);
    r.heard();
    assert!(r.sent().is_empty(), "{:?}", r.sent());
}

#[test]
fn a_typed_request_waits_its_turn_and_stop_ends_both() {
    for stop in [false, true] {
        let stub = slow_model(Duration::from_millis(500), "none");
        let r = start(desk(), Mode::Autopilot, &stub.url);
        r.pilot.ask("the calculating one");
        r.pilot.ask("press 7");
        assert!(r.sent().is_empty());
        if stop {
            r.pilot.stop();
        }
        r.heard();
        let want = if stop { vec![] } else { vec![press(digit(7))] };
        assert_eq!(r.sent(), want, "stop: {stop}");
    }
}

/// A terminal is known for one whatever its application is called.
#[test]
fn typing_into_a_terminal_in_another_language_waits() {
    let mut d = desk();
    d.windows = vec![window(1, "Терминал", true)];
    d.windows[0].title = "z — -zsh — 80×24".into();
    let mut screen = control(60, Role::Text, "shell", 0, 40);
    screen.focused = true;
    screen.value = Some("z@mac ~ % ".into());
    d.elements = vec![screen];
    let r = rig(d, Mode::Autopilot);
    r.say("type hello");
    assert!(r.sent().is_empty(), "typed unasked: {:?}", r.sent());
}

#[test]
fn a_yes_in_words_never_runs_what_cannot_be_undone() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press Move to Trash");
    r.say("Yeah.");
    assert!(r.sent().is_empty());
    r.held();
}

#[test]
fn what_the_person_types_or_clicks_elsewhere_is_no_yes() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("press Move to Trash");
    touch(&r.desk);
    std::thread::sleep(Duration::from_millis(100));
    r.heard();
    assert!(r.sent().is_empty());
    r.held();
}

#[test]
fn a_change_of_mode_drops_the_step_that_waits() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press Move to Trash");
    r.held();
    r.pilot.set_mode(Mode::Manual);
    r.heard();
    assert!(r.pending().is_empty(), "{:?}", r.pending());
}

/// A password prompt of the system is up, though not in front.
#[test]
fn nothing_is_pressed_while_the_system_asks_for_a_password() {
    let mut d = desk();
    let mut prompt = window(2, "SecurityAgent", false);
    prompt.rect = Rect {
        x: 500,
        y: 500,
        w: 100,
        h: 100,
    };
    d.windows.push(prompt);
    let r = rig(d, Mode::Autopilot);
    r.say("press 7");
    assert!(r.sent().is_empty(), "{:?}", r.sent());
}

#[test]
fn closing_a_named_application_runs_without_a_question() {
    let mut d = desk();
    d.windows.push(window(2, "Safari", false));
    let r = rig(d, Mode::Autopilot);
    r.say("could you close safari please");
    assert!(r.pending().is_empty());
    assert!(!r.sent().is_empty(), "nothing was closed");
}

#[test]
fn quitting_an_application_asks_once() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("open notes and quit calculator");
    assert_eq!(r.pending().len(), 1, "{:?}", r.pending());
}

#[test]
fn a_control_that_moved_is_followed() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press 7");
    let held = r.held();
    if let Some(e) = r.desk.desk().element(digit(7)) {
        e.rect.x += 50;
    }
    r.give(held.step.id, true, false);
    assert_eq!(r.sent(), [press(digit(7))]);
}

#[test]
fn a_control_that_is_gone_or_renamed_stops_the_step() {
    for rename in [false, true] {
        let r = rig(desk(), Mode::Cowork);
        r.say("press 7");
        let held = r.held();
        {
            let mut d = r.desk.desk();
            if rename {
                if let Some(e) = d.element(digit(7)) {
                    e.name = "Find".into();
                }
            } else {
                // Two that look alike stand where it stood.
                d.elements.retain(|e| e.id != digit(7));
                d.elements.push(control(77, Role::Button, "7", 130, 10));
                d.elements.push(control(78, Role::Button, "7", 130, 100));
            }
        }
        r.give(held.step.id, true, false);
        assert!(r.sent().is_empty(), "renamed: {rename}");
    }
}

#[test]
fn typing_is_undone_on_request_where_it_was_typed() {
    let mut d = desk();
    d.element(DISPLAY).expect("display").focused = true;
    let r = rig(d, Mode::Autopilot);
    r.say("type hello");
    r.say("undo that");
    assert_eq!(r.sent(), [typed("hello"), keys(&[COMMAND, "z"])]);
}

#[test]
fn a_closed_tab_is_reopened_on_undo() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("close tab");
    r.say("undo that");
    assert_eq!(
        r.sent(),
        [keys(&[COMMAND, "w"]), keys(&[COMMAND, "shift", "t"])]
    );
}

#[test]
fn what_went_to_the_trash_is_put_back_on_undo() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press Move to Trash");
    r.give(r.held().step.id, true, false);
    r.pilot.set_mode(Mode::Autopilot);
    r.say("undo that");
    assert_eq!(r.sent(), [press(TRASH), keys(&[COMMAND, "z"])]);
}

/// Undo sent to another application would undo the wrong thing there.
#[test]
fn undo_is_not_sent_to_another_application() {
    let mut d = desk();
    d.element(DISPLAY).expect("display").focused = true;
    let r = rig(d, Mode::Autopilot);
    r.say("type hello");
    r.desk.desk().windows = vec![window(2, "mail", true)];
    r.say("undo that");
    assert_eq!(r.sent(), [typed("hello")]);
}

#[test]
fn a_click_that_cannot_be_taken_back_offers_no_undo() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("press 7");
    r.say("undo that");
    assert_eq!(r.sent(), [press(digit(7))]);
}

#[test]
fn the_history_holds_the_request_the_target_and_the_result() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("please press 7");
    let store = Store::open(&r.home.path().join("memory/autopilot.db"), 30).expect("history");
    let all = serde_json::to_string(&store.recent(20).expect("records")).expect("json");
    assert!(all.contains("calculator"), "no target: {all}");
    assert!(all.contains("\"ok\":true"), "no result: {all}");
    assert!(all.contains("please press 7"), "no request: {all}");
}

/// Speed: an application that opened is not read through to see that it did.
#[test]
fn opening_an_application_is_checked_without_reading_its_controls() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("status");
    r.desk.desk().then = Some(|fake| fake.desk().looks = 0);
    r.pilot.ask("open notes");
    r.until_ran();
    assert_eq!(r.sent().len(), 1);
    assert_eq!(r.desk.desk().looks, 0, "reads of the screen after opening");
}

#[test]
fn numbers_said_in_words_are_added_on_a_cleared_keypad() {
    let mut d = desk();
    d.elements
        .push(control(13, Role::Button, "Clear", 130, 10));
    d.append(DISPLAY, "5");
    let stub = first_choice();
    let r = start(d, Mode::Autopilot, &stub.url);
    r.say("Add seven and four.");
    assert_eq!(
        r.sent(),
        [
            press(13),
            press(digit(7)),
            press(PLUS),
            press(digit(4)),
            press(EQUALS)
        ]
    );
    assert_eq!(model_calls(&stub), 0, "a sum needs no model");
}

/// A request may use twenty acts, and uses all of them before it is stopped.
#[test]
fn twenty_acts_are_sent_and_the_twenty_first_is_not() {
    let r = rig(desk(), Mode::Autopilot);
    let said = r.say("add 123456 and 123456 then add 123456 and 1");
    assert_eq!(r.sent().len(), 20);
    assert!(
        replies(&said).iter().any(|t| t.contains("20 acts")),
        "{said:?}"
    );
}

#[test]
fn an_exact_command_needs_no_model_and_is_done_in_one_act() {
    let stub = first_choice();
    let r = start(desk(), Mode::Autopilot, &stub.url);
    r.say("scroll down");
    assert!(
        matches!(r.sent()[..], [Act::Scroll { .. }]),
        "{:?}",
        r.sent()
    );
    assert_eq!(model_calls(&stub), 0);
}

#[test]
fn only_the_first_step_is_proposed_in_manual() {
    let stub = first_choice();
    let r = start(desk(), Mode::Manual, &stub.url);
    let events = r.say("press 7 then press 8");
    assert_eq!(proposals(&events).len(), 1);
    assert!(r.sent().is_empty());
    assert_eq!(model_calls(&stub), 0);
}

#[test]
fn two_applications_named_together_are_both_opened() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("open notes and mail");
    let open = |t: &str| Act::Open { target: t.into() };
    assert_eq!(r.sent(), [open("notes"), open("mail")]);
}

#[test]
fn a_bare_address_is_opened_in_the_browser() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("open example.com");
    assert_eq!(
        r.sent(),
        [Act::Open {
            target: "https://example.com".into()
        }]
    );
}
