//! From a sentence to a finished job: what is planned by rule, what goes to a
//! model, and what the screen does in between.

use super::*;

/// A notes window: a button that starts a note, and where its text goes.
fn pad() -> Desk {
    let mut d = desk();
    d.windows = vec![window(1, "notepad", true)];
    let mut body = control(3, Role::Text, "Body", 100, 180);
    body.focused = true;
    d.elements = vec![
        control(1, Role::Button, "New Note", 100, 100),
        control(2, Role::Field, "Title", 100, 140),
        body,
        control(4, Role::Button, "Share", 100, 220),
        control(DISPLAY, Role::Text, "display", 200, 200),
    ];
    d
}

/// The notes window with these controls added.
fn with(extra: &[(u64, Role, &str)]) -> Desk {
    let mut d = pad();
    for (i, (id, role, name)) in extra.iter().enumerate() {
        d.elements
            .push(control(*id, *role, name, 200, 40 * i as i32));
    }
    d
}

#[test]
fn asking_to_be_shown_something_clicks_nothing() {
    for carts in 0..3 {
        let extra: Vec<_> = (0..carts).map(|i| (10 + i, Role::Button, "Panier")).collect();
        let stub = first_choice();
        let r = start(with(&extra), Mode::Autopilot, &stub.url);
        r.say("Montre-moi mon panier");
        assert!(r.sent().is_empty(), "{carts}: {:?}", r.sent());
        assert_eq!(model_calls(&stub), 0, "{carts}");
    }
}

#[test]
fn an_action_after_a_request_to_be_shown_still_reaches_the_model() {
    let stub = first_choice();
    let r = start(pad(), Mode::Autopilot, &stub.url);
    r.say("Montre-moi le panier puis clique sur New Note");
    assert!(model_calls(&stub) > 0);
}

/// One pick that may be wrong is checked by a second, in another order.
#[test]
fn when_two_picks_disagree_the_person_is_asked() {
    let stub = first_choice();
    let r = start(
        with(&[(10, Role::Button, "Weather"), (11, Role::Button, "News")]),
        Mode::Autopilot,
        &stub.url,
    );
    r.say("click the weather forecast");
    assert!(r.sent().is_empty(), "{:?}", r.sent());
    assert_eq!(model_calls(&stub), 2);
}

#[test]
fn two_controls_of_one_name_are_asked_about_without_a_model() {
    let stub = first_choice();
    let r = start(
        with(&[(10, Role::Button, "Save"), (11, Role::Button, "Save")]),
        Mode::Autopilot,
        &stub.url,
    );
    let said = replies(&r.say("Click Save"));
    assert!(said.iter().any(|t| t.contains("Which one")), "{said:?}");
    assert!(r.sent().is_empty());
    assert_eq!(model_calls(&stub), 0);
}

/// A request that needs more than one screen is carried to its end.
#[test]
fn a_note_is_started_and_its_text_typed() {
    let stub = first_choice();
    let r = start(pad(), Mode::Autopilot, &stub.url);
    r.say("Create a note that says fresh milk");
    assert_eq!(r.sent(), [press(1), typed("fresh milk")]);
}

#[test]
fn a_spoken_stop_ends_a_request_being_decided() {
    for word in [
        "stop",
        "Stop.",
        "Wait.",
        "Cancel.",
        "Stop it.",
        "No, stop!",
        "Hold on.",
        "Never mind.",
    ] {
        let mut d = pad();
        d.slow = Duration::from_millis(300);
        let r = rig(d, Mode::Autopilot);
        r.pilot.ask("press New Note then press Title");
        let end = std::time::Instant::now() + HUNG;
        while r.sent().is_empty() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        // Said while the first step is still under way.
        r.say(word);
        assert_eq!(r.sent(), [press(1)], "\"{word}\"");
    }
}

#[test]
fn words_that_only_hold_a_stop_word_do_not_stop() {
    for words in ["Stop the music.", "Don't stop.", "Cancel the meeting with Dana.", "No."] {
        let mut d = pad();
        d.slow = Duration::from_millis(100);
        let r = rig(d, Mode::Autopilot);
        r.pilot.ask("press New Note then press Title");
        r.say(words);
        assert_eq!(r.sent(), [press(1), press(2)], "\"{words}\"");
    }
}

/// Menu commands are chosen while their menu is closed, without the pointer.
#[test]
fn a_command_in_a_closed_menu_is_chosen() {
    for (request, name, held) in [
        ("Export as PDF, please", "Export as PDF…", false),
        ("Put this window on the left half of the screen", "Left", false),
        ("Delete note", "Delete Note", true),
    ] {
        let mut d = with(&[(20, Role::Item, name)]);
        d.element(20).expect("item").showing = false;
        let r = rig(d, Mode::Autopilot);
        r.say(request);
        if held {
            assert_eq!(r.held().step.acts, [press(20)], "{request}");
        } else {
            assert_eq!(r.sent(), [press(20)], "{request}");
        }
    }
}

#[test]
fn an_application_is_opened_as_a_later_step() {
    let r = rig(pad(), Mode::Autopilot);
    r.say("Make me a note and afterwards go to mail");
    assert!(
        r.sent().contains(&Act::Open {
            target: "mail".into()
        }),
        "{:?}",
        r.sent()
    );
}

#[test]
fn what_cannot_be_carried_out_is_not_reported_as_done() {
    let stub = Stub::hanzod("zen7", serde_json::json!({"id": "none"}));
    let r = start(pad(), Mode::Autopilot, &stub.url);
    let events = r.say("Make me a note that sings");
    assert!(r.sent().is_empty());
    assert!(!events.iter().any(|e| matches!(e, Event::Ran { ok: true, .. })));
    assert!(!replies(&events).is_empty(), "nothing was said");
}

#[test]
fn text_the_person_never_said_is_not_typed() {
    let stub = Stub::hanzod("zen7", serde_json::json!({"id": "c1", "text": "Dear Dana"}));
    let r = start(pad(), Mode::Autopilot, &stub.url);
    r.say("Make me a note that says something polite");
    assert!(
        !r.sent().iter().any(|a| matches!(a, Act::Type { .. })),
        "{:?}",
        r.sent()
    );
}

#[test]
fn a_delete_the_person_never_named_waits() {
    let mut d = pad();
    d.elements = vec![control(5, Role::Button, "Delete", 100, 260)];
    let stub = first_choice();
    let r = start(d, Mode::Autopilot, &stub.url);
    r.say("Make me a fresh note");
    assert_eq!(r.held().step.acts, [press(5)]);
    assert!(r.sent().is_empty());
}

/// The next act waits until the screen has stopped changing.
#[test]
fn the_next_step_waits_until_the_screen_is_quiet() {
    let mut d = pad();
    d.then = Some(|fake| {
        let mut d = fake.desk();
        if d.sent.len() > 1 {
            // The second act: how far the screen had come when it was sent.
            let seen = d.element(2).and_then(|e| e.value.clone());
            d.element(1).expect("button").value = seen;
            return;
        }
        let later = fake.clone();
        std::thread::spawn(move || {
            for i in 1..=4 {
                std::thread::sleep(Duration::from_millis(40));
                later.desk().element(2).expect("title").value = Some(i.to_string());
            }
        });
    });
    let r = rig(d, Mode::Autopilot);
    r.say("press New Note then press Title");
    assert_eq!(r.sent().len(), 2);
    let at = r.desk.desk().element(1).expect("button").value.clone();
    assert_eq!(at.as_deref(), Some("4"), "sent while the screen still moved");
}

/// A named key goes to the application without reading its controls first.
#[test]
fn a_digit_is_pressed_as_a_key_where_there_is_no_button() {
    let r = rig(pad(), Mode::Autopilot);
    r.say("press 7");
    assert_eq!(r.sent(), [keys(&["7"])]);
}

#[test]
fn keys_are_not_sent_to_an_application_that_came_to_the_front() {
    let r = rig(pad(), Mode::Cowork);
    r.say("press enter");
    let held = r.held();
    r.desk.desk().windows = vec![window(2, "mail", true)];
    r.give(held.step.id, true, false);
    assert!(r.sent().is_empty(), "{:?}", r.sent());
}

#[test]
fn a_question_about_where_something_is_clicks_nothing() {
    let stub = first_choice();
    let r = start(pad(), Mode::Autopilot, &stub.url);
    let events = r.say("where is the sharing");
    assert!(r.sent().is_empty(), "{:?}", r.sent());
    let offered = proposals(&events);
    assert!(offered.is_empty(), "it offers to press: {offered:?}");
}

#[test]
fn a_where_question_that_goes_on_to_an_action_still_acts() {
    let stub = first_choice();
    let r = start(pad(), Mode::Autopilot, &stub.url);
    let events = r.say("where is the sharing and click it");
    assert!(!proposals(&events).is_empty(), "{events:?}");
}

#[test]
fn a_target_that_appears_a_moment_later_is_still_used() {
    let mut d = pad();
    d.elements.retain(|e| e.id != 1);
    let r = rig(d, Mode::Autopilot);
    r.pilot.ask("press New Note");
    std::thread::sleep(Duration::from_millis(150));
    r.desk
        .desk()
        .elements
        .push(control(1, Role::Button, "New Note", 100, 100));
    r.heard();
    assert_eq!(r.sent(), [press(1)]);
}
