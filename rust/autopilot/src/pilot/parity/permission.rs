//! What waits for the person, and what their yes is good for.

use super::*;
use crate::guard::Grant;
use crate::Risk;

#[test]
fn a_yes_without_always_lasts_one_request() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press 7");
    r.give(r.held().step.id, true, false);
    assert_eq!(r.sent(), [press(digit(7))]);
    assert!(r.pilot.snapshot().grants.is_empty());
    r.say("press 7");
    r.held();
    assert_eq!(r.sent(), [press(digit(7))], "it asks again");
}

#[test]
fn what_was_allowed_for_good_is_asked_again_once_taken_back() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press 7");
    r.give(r.held().step.id, true, true);
    let grants = r.pilot.snapshot().grants;
    assert_eq!(
        grants,
        [Grant::App {
            app: "calculator".into()
        }]
    );
    r.say("press 7");
    assert_eq!(r.sent().len(), 2);
    r.pilot.forget(grants[0].clone());
    r.say("press 7");
    r.held();
    assert_eq!(r.sent().len(), 2);
}

/// Someone who chose to be left alone is not asked, also about what cannot be
/// undone. Autopilot is the mode that asks least.
#[test]
fn autopilot_runs_the_persons_own_request_without_asking() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("press Move to Trash");
    assert_eq!(r.sent(), [press(TRASH)]);
    assert!(r.pending().is_empty(), "{:?}", r.pending());
}

#[test]
fn cowork_asks_before_what_cannot_be_undone() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press Move to Trash");
    assert_eq!(r.held().step.risk, Risk::Final);
    assert!(r.sent().is_empty());
}

#[test]
fn one_yes_covers_the_whole_request() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press 1 then press 7");
    r.give(r.held().step.id, true, false);
    assert_eq!(r.sent(), [press(digit(1)), press(digit(7))]);
    assert!(r.pending().is_empty(), "it asked twice: {:?}", r.pending());
}

#[test]
fn an_allowed_application_is_still_asked_before_what_cannot_be_undone() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press 7");
    r.give(r.held().step.id, true, true);
    r.say("press Move to Trash");
    assert_eq!(r.held().step.risk, Risk::Final);
    assert_eq!(r.sent(), [press(digit(7))]);
}

#[test]
fn a_final_step_is_allowed_once_and_never_for_good() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press Move to Trash");
    let held = r.held();
    assert_eq!(held.grant, None);
    r.give(held.step.id, true, true);
    assert_eq!(r.sent(), [press(TRASH)]);
    assert!(r.pilot.snapshot().grants.is_empty());
}

/// Without a way to tell whether the person is at the computer, taking over
/// cannot be noticed, so nothing is sent.
#[test]
fn nothing_is_sent_when_the_person_cannot_be_noticed() {
    let mut d = desk();
    d.idle = None;
    let r = rig(d, Mode::Autopilot);
    let events = r.say("press 7");
    assert!(r.sent().is_empty());
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Ran { ok: false, detail, .. } if detail.contains("cannot be told"))),
        "{events:?}"
    );
}

#[test]
fn an_application_without_a_name_is_never_remembered() {
    let mut d = desk();
    d.windows = vec![window(1, "", true)];
    let r = rig(d, Mode::Cowork);
    r.say("press 7");
    r.give(r.held().step.id, true, true);
    assert_eq!(r.sent(), [press(digit(7))]);
    assert_eq!(r.pilot.snapshot().grants, []);
}

/// Allowing one application to be opened allows nothing in the one that
/// happened to be in front.
#[test]
fn always_for_opening_one_application_allows_nothing_in_another() {
    let r = rig(desk(), Mode::Cowork);
    r.say("open notes");
    r.give(r.held().step.id, true, true);
    let calculator = Grant::App {
        app: "calculator".into(),
    };
    assert!(
        !r.pilot.snapshot().grants.contains(&calculator),
        "{:?}",
        r.pilot.snapshot().grants
    );
}

#[test]
fn a_held_step_is_answered_in_words() {
    for (word, acts) in [("Yeah.", true), ("yes", true), ("No", false)] {
        let r = rig(desk(), Mode::Cowork);
        r.say("press 7");
        r.held();
        r.say(word);
        assert!(r.pending().is_empty(), "\"{word}\" leaves the step waiting");
        assert_eq!(r.sent() == [press(digit(7))], acts, "\"{word}\"");
    }
}

#[test]
fn the_screen_is_looked_at_again_after_the_yes() {
    let r = rig(desk(), Mode::Cowork);
    r.say("press 7");
    let held = r.held();
    r.desk.desk().elements.clear();
    r.give(held.step.id, true, false);
    assert!(r.sent().is_empty());
}
