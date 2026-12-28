//! What heard words mean while a reply plays and while turns overlap.

mod support;

use hanzo_voice::session::{Effect, Event};
use support::{jobs, quiet, requests, sentence, told, Room};

/// Each case is a reply being spoken and what the recognizer wrote while it
/// played. Gives back the cases that still became a request.
fn taken(cases: &[(&str, &str)]) -> Vec<String> {
    let mut room = Room::new();
    let mut wrong = Vec::new();
    for (reply, heard) in cases {
        room.core.speaking(true);
        let events = room.say(heard);
        if !requests(&events).is_empty() {
            wrong.push(format!("over \"{reply}\": \"{heard}\""));
        }
    }
    wrong
}

#[test]
fn our_own_words_are_no_request() {
    const LONG: &str = "You have three letters from the bank, the school and the club.";
    let wrong = taken(&[
        ("Done, opened the browser.", "Done, opened the browser."),
        ("Done, opened the browser.", "opened the browser"),
        (
            "The page is about the history of the river ferry.",
            "the page is about a history of river ferry",
        ),
        (LONG, "Letters from the bank."),
        (LONG, "three letters from the bank"),
    ]);
    assert!(wrong.is_empty(), "became requests: {wrong:#?}");
}

#[test]
fn a_confirmation_heard_back_is_no_request() {
    let wrong = taken(&[
        ("Done, pressed Return.", "Done. Press return."),
        ("Done, opened the browser.", "Done. Open browser."),
        ("Done, scrolled down.", "Then scroll."),
        ("Done, clicked Archive.", "Then click Archive."),
    ]);
    assert!(wrong.is_empty(), "became requests: {wrong:#?}");
}

#[test]
fn a_reply_decoded_late_is_still_known() {
    let mut room = Room::new();
    room.core.speaking(true);
    let effects = room.utter(sentence());
    room.core.speaking(false);
    room.core.speaking(true);
    let events = room.write(effects, "three letters from the bank");
    assert!(requests(&events).is_empty(), "{events:?}");
}

#[test]
fn over_a_reply_speech_cuts_it_and_only_the_short_words_are_taken() {
    let mut room = Room::new();
    for heard in [
        "Open Notes",
        "Close the window",
        "New tab",
        "Scroll down",
        "Press return",
        "Click the second one please",
        "第一个",
    ] {
        room.core.speaking(true);
        let effects = room.utter(sentence());
        assert!(
            effects.iter().any(|e| matches!(e, Effect::Quiet)),
            "the reply is not cut for {heard}"
        );
        // Its words are not taken: over speakers they may be the reply's own.
        let events = room.write(effects, heard);
        assert!(requests(&events).is_empty(), "{events:?}");
    }
    room.core.speaking(true);
    assert!(room.say("Stop.").contains(&Event::Stop));
}

#[test]
fn a_stop_at_the_end_of_an_echo_still_stops() {
    let mut room = Room::new();
    let mut wrong = Vec::new();
    for heard in [
        "the page is about stop",
        "Done. Open browser. Stop.",
        "the letters are stop",
    ] {
        room.core.speaking(true);
        let events = room.say(heard);
        if !events.contains(&Event::Stop) {
            wrong.push(heard);
        }
    }
    assert!(wrong.is_empty(), "no stop for {wrong:?}");
}

#[test]
fn over_speakers_only_the_short_words_are_taken() {
    let wrong = taken(&[
        ("You have three letters.", "Open Notes"),
        ("You have three letters.", "系统。"),
        ("You have three letters.", "Click the second one please"),
    ]);
    assert!(wrong.is_empty(), "became requests: {wrong:#?}");
}

#[test]
fn the_same_words_count_when_no_reply_plays() {
    let mut room = Room::new();
    assert_eq!(
        requests(&room.say("opened the browser")),
        ["opened the browser"]
    );
    room.core.speaking(true);
    room.core.speaking(false);
    assert_eq!(
        requests(&room.say("opened the browser")),
        ["opened the browser"]
    );
}

#[test]
fn a_transcript_of_an_earlier_pause_is_never_the_request() {
    // A pause, more words, the end: the first transcript arrives only now.
    let mut room = Room::new();
    let mut effects = room.hear(&quiet(500));
    effects.extend(room.hear(sentence()));
    effects.extend(room.hear(&quiet(220)));
    let early = jobs(&effects)
        .last()
        .expect("a transcript at the pause")
        .turn;
    let mut rest = room.hear(sentence());
    assert!(
        told_ref(&rest).contains(&Event::Discard),
        "the pause was too long"
    );
    rest.extend(room.hear(&quiet(800)));
    assert!(!jobs(&rest).is_empty(), "nothing to transcribe at the end");
    let events = told(room.core.transcribed(early, "delete the".into(), room.now));
    assert!(
        requests(&events).is_empty(),
        "the cut off words became the request: {events:?}"
    );
}

fn told_ref(effects: &[Effect]) -> Vec<Event> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Tell(event) => Some(event.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn pressing_the_key_again_drops_what_came_before() {
    let mut room = Room::new();
    let now = room.now;
    room.core.hold(true, now).unwrap();
    room.hear(sentence());
    room.core.hold(false, now).unwrap();
    room.core.hold(true, now).unwrap();
    let short = &sentence()[..sentence().len() / 2];
    room.hear(short);
    let effects = room.core.hold(false, room.now).unwrap();
    let job = jobs(&effects);
    assert_eq!(job.len(), 1);
    assert!(
        job[0].sound.len() <= short.len() + 512,
        "sound from before the key is in it"
    );
}

#[test]
fn one_stretch_of_sound_can_end_a_request_and_begin_the_next() {
    let mut room = Room::new();
    let mut sound = quiet(500);
    sound.extend_from_slice(sentence());
    sound.extend(quiet(800));
    sound.extend_from_slice(sentence());
    sound.extend(quiet(800));
    let effects = room.core.sound(&sound, room.now).unwrap();
    let mut turns: Vec<u64> = jobs(&effects).iter().map(|j| j.turn).collect();
    turns.dedup();
    assert_eq!(turns, [1, 2]);
}

#[test]
fn the_size_of_the_pieces_does_not_change_what_is_heard() {
    let heard = |chunk: usize, offset: usize| {
        let mut room = Room::new();
        let mut sound = quiet(500);
        sound.extend(std::iter::repeat_n(0.0, offset));
        sound.extend_from_slice(sentence());
        sound.extend(quiet(800));
        let mut effects = Vec::new();
        for piece in sound.chunks(chunk) {
            effects.extend(room.core.sound(piece, room.now).unwrap());
        }
        jobs(&effects).last().expect("a request").sound.clone()
    };
    for offset in [0, 320, 640, 960, 1280] {
        let small = heard(320, offset);
        for chunk in [160, 777, 1600] {
            assert!(
                heard(chunk, offset) == small,
                "pieces of {chunk}, offset {offset}"
            );
        }
        // The first word is in it: nearly all of the sentence, plus the lead.
        assert!(
            small.len() >= sentence().len() * 9 / 10,
            "{} of {}",
            small.len(),
            sentence().len()
        );
    }
}

#[test]
fn speech_is_noticed_after_a_long_quiet() {
    let mut room = Room::new();
    assert!(jobs(&room.hear(&quiet(120_000))).is_empty());
    assert!(!jobs(&room.utter(sentence())).is_empty());
}

#[test]
fn the_same_sound_gives_the_same_request_again() {
    let mut room = Room::new();
    let mut once = || {
        let now = room.now;
        room.core.hold(true, now).unwrap();
        let mut effects = room.hear(sentence());
        effects.extend(room.core.hold(false, room.now).unwrap());
        jobs(&effects).last().expect("a request").sound.len()
    };
    let first = once();
    let second = once();
    assert!(first.abs_diff(second) <= 512, "{first} then {second}");
}
