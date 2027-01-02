//! Waiting for "Hey Autopilot" (and legacy "Hey Hanzo").

mod support;

use std::time::Duration;

use hanzo_voice::{session::Event, words::Answer};
use support::{jobs, quiet, requests, sentence, spoken, Room};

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

#[test]
fn how_long_it_stays_awake_after_a_request_is_chosen() {
    for (stay, later, taken) in [(0, 0, false), (10, 0, true), (30, 20, true), (10, 11, false)] {
        let mut room = Room::with(true);
        room.core.stay(Duration::from_secs(stay));
        say(
            &mut room,
            "Hey Hanzo, click search.",
            "Hey Hanzo, click Search.",
        );
        room.now += Duration::from_secs(later);
        let next = say(&mut room, "Click add one.", "Click Add One.");
        assert_eq!(!requests(&next).is_empty(), taken, "{stay} s, {later} s on");
    }
}

#[test]
fn a_sentence_begun_with_the_phrase_is_finished_without_it() {
    let mut room = Room::with(true);
    room.core.stay(Duration::ZERO);
    let held = say(&mut room, "Hey Hanzo, show me.", "Hey Hanzo, show me.");
    assert!(requests(&held).is_empty(), "{held:?}");
    let mut effects = room.hear(sentence());
    effects.extend(room.hear(&quiet(800)));
    let events = room.write(effects, "the files");
    assert_eq!(requests(&events), ["show me the files"]);
}

#[test]
fn a_rest_that_takes_too_long_is_a_request_of_its_own() {
    let mut room = Room::with(true);
    room.core.stay(Duration::ZERO);
    let held = say(&mut room, "Hey Hanzo, show me.", "Hey Hanzo, show me.");
    assert!(requests(&held).is_empty(), "{held:?}");
    let mut effects = Vec::new();
    for _ in 0..8 {
        effects.extend(room.hear(sentence()));
    }
    effects.extend(room.hear(&quiet(800)));
    let events = room.write(effects, "open the files");
    assert_eq!(requests(&events), ["show me.", "open the files"]);
}

#[test]
fn the_name_alone_wakes_when_chosen() {
    let mut room = Room::alone();
    let events = say(&mut room, "Hanzo, click search.", "Hanzo, click Search.");
    assert!(events.contains(&Event::Woke), "not woken: {events:?}");
    assert_eq!(requests(&events), ["click Search."]);
}

#[test]
fn autopilot_phrase_and_the_request_in_one_breath() {
    let mut room = Room::with(true);
    let events = say(
        &mut room,
        "Hey Autopilot, click search.",
        "Hey Autopilot, click Search.",
    );
    assert!(events.contains(&Event::Woke), "not woken: {events:?}");
    assert_eq!(requests(&events), ["click Search."]);
}

#[test]
fn autopilot_phrase_a_pause_then_the_request() {
    let mut room = Room::with(true);
    let woke = say(&mut room, "Hey Autopilot.", "Hey Autopilot.");
    assert!(woke.contains(&Event::Woke), "not woken: {woke:?}");
    assert!(requests(&woke).is_empty());
    let events = say(&mut room, "Click search.", "Click Search.");
    assert_eq!(requests(&events), ["Click Search."]);
}

#[test]
fn autopilot_alone_wakes_when_chosen() {
    let mut room = Room::alone();
    let events = say(
        &mut room,
        "Autopilot, click search.",
        "Autopilot, click Search.",
    );
    assert!(events.contains(&Event::Woke), "not woken: {events:?}");
    assert_eq!(requests(&events), ["click Search."]);
}
