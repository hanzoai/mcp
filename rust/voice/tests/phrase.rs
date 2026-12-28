//! Waiting for "Hey Hanzo".

mod support;

use std::time::Duration;

use hanzo_voice::{session::Event, words::Answer};
use support::{jobs, quiet, requests, spoken, Room};

/// Says `aloud` and has the recognizer write `text`.
fn say(room: &mut Room, aloud: &str, text: &str) -> Vec<Event> {
    let effects = room.utter(&spoken(aloud));
    room.write(effects, text)
}

#[test]
fn talk_in_the_room_starts_nothing() {
    let mut room = Room::with(true);
    let effects = room.utter(&spoken("We should leave at eight tomorrow."));
    assert!(jobs(&effects).is_empty(), "room talk is transcribed");
    let events = room.write(effects, "Click Search.");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Early(_) | Event::Said(_) | Event::Woke)),
        "{events:?}"
    );
}

#[test]
fn the_phrase_and_the_request_in_one_breath() {
    let mut room = Room::with(true);
    let events = say(
        &mut room,
        "Hey Hanzo, click search.",
        "Hey Hanzo, click Search.",
    );
    assert!(events.contains(&Event::Woke), "not woken: {events:?}");
    assert_eq!(requests(&events), ["click Search."]);
}

#[test]
fn the_phrase_a_pause_then_the_request() {
    let mut room = Room::with(true);
    let woke = say(&mut room, "Hey Hanzo.", "Hey Hanzo.");
    assert!(woke.contains(&Event::Woke), "not woken: {woke:?}");
    assert!(requests(&woke).is_empty());
    let events = say(&mut room, "Click search.", "Click Search.");
    assert_eq!(requests(&events), ["Click Search."]);
    // The wait ends by itself.
    say(&mut room, "Hey Hanzo.", "Hey Hanzo.");
    room.now += Duration::from_secs(9);
    let late = say(&mut room, "Click add one.", "Click Add One.");
    assert!(requests(&late).is_empty(), "{late:?}");
}

#[test]
fn a_follow_up_needs_no_phrase() {
    let mut room = Room::with(true);
    let first = say(
        &mut room,
        "Hey Hanzo, click search.",
        "Hey Hanzo, click Search.",
    );
    assert_eq!(requests(&first), ["click Search."]);
    let next = say(&mut room, "Click add one.", "Click Add One.");
    assert_eq!(requests(&next), ["Click Add One."]);
}

/// A step waits for a yes or no; the words come without the phrase.
fn asked(text: &str) -> Vec<Event> {
    let mut room = Room::with(true);
    let now = room.now;
    room.core.asked(1, true, now);
    say(&mut room, text, text)
}

#[test]
fn stop_and_no_need_no_phrase() {
    for word in ["No.", "Cancel.", "Stop."] {
        let events = asked(word);
        assert!(
            events.contains(&Event::Stop) || events.contains(&Event::Answer(Answer::Refuse(1))),
            "{word}: {events:?}"
        );
        assert!(requests(&events).is_empty());
    }
}

#[test]
fn a_no_with_more_after_it_is_a_no_and_no_new_request() {
    let events = asked("No, click Search.");
    assert!(
        events.contains(&Event::Answer(Answer::Refuse(1))),
        "{events:?}"
    );
    assert!(requests(&events).is_empty(), "{events:?}");
}

#[test]
fn longer_talk_over_a_question_is_no_answer_and_no_request() {
    for talk in [
        "No, I think we should leave at eight tomorrow.",
        "Yes, and then we went home.",
    ] {
        let events = asked(talk);
        assert!(
            requests(&events).is_empty(),
            "room talk became a request: {events:?}"
        );
    }
}

#[test]
fn without_the_phrase_mode_plain_words_are_a_request() {
    let mut room = Room::new();
    room.hear(&quiet(100));
    assert_eq!(requests(&room.say("Click Search.")), ["Click Search."]);
}
