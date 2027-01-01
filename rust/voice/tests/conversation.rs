//! What heard words mean while a reply plays and while turns overlap.

mod support;

use hanzo_voice::{
    session::{Effect, Event},
    words::Correction,
};
use support::{jobs, quiet, requests, sentence, told, Room};

/// Each case is a reply being spoken and what the recognizer wrote while it
/// played. Gives back the cases that still became a request.
fn taken(cases: &[(&str, &str)]) -> Vec<String> {
    let mut room = Room::new();
    let mut wrong = Vec::new();
    for (reply, heard) in cases {
        room.core.speaking(true);
        room.core.reply(reply);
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
    room.core.reply("You have three letters from the bank.");
    let events = room.write(effects, "three letters from the bank");
    assert!(requests(&events).is_empty(), "{events:?}");
}

#[test]
fn over_a_reply_a_request_counts() {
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
        let events = room.write(effects, heard);
        assert_eq!(requests(&events), [heard]);
    }
    room.core.speaking(true);
    assert!(room.say("Stop.").contains(&Event::Stop));
}

#[test]
fn a_stop_at_the_end_of_an_echo_still_stops() {
    let mut room = Room::new();
    let mut wrong = Vec::new();
    for (reply, heard) in [
        ("The page is about the river.", "the page is about stop"),
        ("Done, opened the browser.", "Done. Open browser. Stop."),
        ("The letters are from the bank.", "the letters are stop"),
    ] {
        room.core.speaking(true);
        room.core.reply(reply);
        let events = room.say(heard);
        if !events.contains(&Event::Stop) {
            wrong.push(heard);
        }
    }
    assert!(wrong.is_empty(), "no stop for {wrong:?}");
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

#[test]
fn a_finished_sentence_is_told_with_its_words() {
    let mut room = Room::new();
    // Nothing more is heard: the request is told as the words arrive.
    assert_eq!(requests(&room.say("Open the files.")), ["Open the files."]);
    assert!(room.core.due().is_none());
}

#[test]
fn words_left_open_wait_for_the_rest_and_go_alone_without_it() {
    let mut room = Room::new();
    let held = room.say("Show me.");
    assert!(requests(&held).is_empty(), "{held:?}");
    assert!(room.core.due().is_some());
    let later = told(room.hear(&quiet(500)));
    assert_eq!(requests(&later), ["Show me."]);
    assert!(room.core.due().is_none());
}

#[test]
fn a_pause_inside_a_sentence_makes_one_request() {
    let mut room = Room::new();
    assert!(requests(&room.say("Show me.")).is_empty());
    let mut effects = room.hear(sentence());
    effects.extend(room.hear(&quiet(800)));
    let events = room.write(effects, "the files");
    assert_eq!(requests(&events), ["Show me the files"]);
}

#[test]
fn a_stop_drops_words_that_wait() {
    let mut room = Room::new();
    assert!(requests(&room.say("Show me.")).is_empty());
    let mut effects = room.hear(sentence());
    effects.extend(room.hear(&quiet(800)));
    let events = room.write(effects, "Stop.");
    assert!(events.contains(&Event::Stop), "{events:?}");
    let later = told(room.hear(&quiet(2000)));
    assert!(requests(&later).is_empty(), "{later:?}");
}

#[test]
fn words_wait_eight_seconds_at_most() {
    let mut room = Room::new();
    assert!(requests(&room.say("Show me.")).is_empty());
    // While the rest is being said they wait past the 700 ms.
    let mut events = told(room.hear(sentence()));
    assert!(requests(&events).is_empty(), "{events:?}");
    for _ in 0..7 {
        events.extend(told(room.hear(sentence())));
    }
    assert_eq!(requests(&events), ["Show me."]);
}

#[test]
fn letting_the_key_go_waits_for_nothing() {
    let mut room = Room::new();
    let now = room.now;
    room.core.hold(true, now).unwrap();
    room.hear(sentence());
    let effects = room.core.hold(false, room.now).unwrap();
    let events = room.write(effects, "show me");
    assert_eq!(requests(&events), ["show me"]);
}

#[test]
fn words_are_read_while_a_person_speaks_only_on_a_fast_machine() {
    let glances = |effects: &[Effect]| {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Glance(job) => Some(job.turn),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut slow = Room::new();
    slow.hear(&quiet(500));
    assert!(glances(&slow.hear(sentence())).is_empty());

    let mut room = Room::new();
    room.core.pace(true);
    room.hear(&quiet(500));
    let asked = glances(&room.hear(sentence()));
    // One at a time.
    assert_eq!(asked.len(), 1);
    let events = told(room.core.glanced(asked[0], "Please open".into()));
    assert_eq!(events, [Event::Partial("Please open".into())]);
}

#[test]
fn the_request_is_told_with_its_words_put_right() {
    let mut room = Room::new();
    room.core.corrections(vec![Correction {
        heard: "han so".into(),
        meant: "Hanzo".into(),
    }]);
    assert_eq!(requests(&room.say("Ask han so.")), ["Ask Hanzo."]);
}

#[test]
fn progressive_glances_emit_every_quarter_second() {
    let glances = |effects: &[Effect]| {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Glance(job) => Some(job.turn),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut room = Room::new();
    room.core.pace(true);
    room.hear(&quiet(500));
    let piece = &sentence()[..5_120];
    let first = glances(&room.hear(piece));
    assert_eq!(first.len(), 1);
    let partial = told(room.core.glanced(first[0], "Please".into()));
    assert_eq!(partial, [Event::Partial("Please".into())]);
    let second = glances(&room.hear(&sentence()[5_120..10_240]));
    assert_eq!(second.len(), 1);
    let partial = told(room.core.glanced(second[0], "Please open".into()));
    assert_eq!(partial, [Event::Partial("Please open".into())]);
}

#[test]
fn fillers_thinking_pauses_and_self_corrections_merge() {
    let mut room = Room::new();
    assert!(requests(&room.say("um...")).is_empty());
    assert!(requests(&room.say("open um")).is_empty());
    // Pause ~1050 ms total (> 700ms JOIN, < 1200ms THINKING_JOIN) then continue.
    let mut effects = room.hear(&quiet(700));
    effects.extend(room.hear(sentence()));
    effects.extend(room.hear(&quiet(800)));
    let merged = room.write(effects, "Safari.");
    assert_eq!(requests(&merged), ["open Safari."]);
    assert_eq!(
        requests(&room.say("open Safari, I mean Mail.")),
        ["open Mail."]
    );
    assert!(requests(&room.say("Show me.")).is_empty());
    let mut effects = room.hear(sentence());
    effects.extend(room.hear(&quiet(800)));
    let repaired = room.write(effects, "no wait Notes");
    assert_eq!(requests(&repaired), ["Show Notes"]);
}

#[test]
fn core_applies_context_aware_phonetic_asr_repair_and_bias_lexicon() {
    let mut room = Room::new();
    room.core.set_bias_terms(["Zach King", "Ghostty"]);
    assert_eq!(
        requests(&room.say("change your voice to mail")),
        ["change your voice to male"]
    );
    assert_eq!(
        requests(&room.say("open hanzo mail")),
        ["open hanzo mail"]
    );
    assert_eq!(
        requests(&room.say("email zach kind about then 7")),
        ["email Zach King about Zen 7"]
    );
    assert_eq!(
        requests(&room.say("open ghost tea")),
        ["open Ghostty"]
    );
}

#[test]
fn core_backchannel_aware_barge_in_ducks_acknowledgements_and_interrupts_commands() {
    use hanzo_voice::{BargeInDecision, InterruptReason};

    let mut room = Room::new();
    room.core.set_backchannel_aware_barge_in(true);
    room.core.pace(true);
    room.core.speaking(true);
    room.core.reply("Here is the deployment status for staging.");

    // Brief (~256 ms) vocalization while TTS plays: ducks without cutting off TTS.
    let brief = &sentence()[..4_096];
    let effects = room.utter(brief);
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Quiet)),
        "brief backchannel must not emit Effect::Quiet"
    );
    for e in &effects {
        if let Effect::Glance(job) = e {
            let g = room.core.glanced(job.turn, "mm-hmm".into());
            assert!(
                !g.iter().any(|ef| matches!(ef, Effect::Quiet)),
                "backchannel glance must not cut off TTS"
            );
        }
    }
    let events = room.write(effects, "mm-hmm");
    assert!(
        requests(&events).is_empty(),
        "pure backchannel over active TTS must not become a user command: {events:?}"
    );

    // Streaming partial redirect immediately interrupts TTS with Effect::Quiet.
    room.core.speaking(true);
    let mut effects = room.hear(&quiet(500));
    effects.extend(room.hear(&sentence()[..5_120]));
    let glance_turn = effects
        .iter()
        .find_map(|e| match e {
            Effect::Glance(job) => Some(job.turn),
            _ => None,
        })
        .expect("expected Glance job during active speaking with backchannel_aware_barge_in");
    let partial_effects = room
        .core
        .glanced(glance_turn, "actually open Notes".into());
    assert!(
        partial_effects.iter().any(|e| matches!(e, Effect::Quiet)),
        "redirect partial must emit Effect::Quiet immediately"
    );
    assert_eq!(
        room.core.barge_in_decision(),
        BargeInDecision::Interrupt {
            reason: InterruptReason::RedirectIntent
        }
    );
}
