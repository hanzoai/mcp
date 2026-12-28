//! Changing one's mind, and doing things oneself while it works.

use super::*;

/// The acts of a request that was called off in the same breath.
#[test]
fn only_the_corrected_request_is_carried_out() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("press Move to Trash, no wait, press 7.");
    assert_eq!(r.sent(), [press(digit(7))]);
    assert!(r.pending().is_empty(), "{:?}", r.pending());
}

#[test]
fn a_no_that_names_another_step_replaces_the_one_waiting() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("press Move to Trash");
    r.held();
    r.say("No, click 7 instead.");
    assert_eq!(r.sent(), [press(digit(7))]);
    assert!(r.pending().is_empty(), "{:?}", r.pending());
}

#[test]
fn a_no_that_asks_for_nothing_only_drops_the_step() {
    for word in ["No.", "No, don't click it.", "No, stop."] {
        let r = rig(desk(), Mode::Cowork);
        r.say("press Move to Trash");
        r.held();
        r.say(word);
        assert!(r.sent().is_empty(), "\"{word}\"");
        assert!(r.pending().is_empty(), "\"{word}\" leaves the step waiting");
    }
}

#[test]
fn a_request_called_off_never_starts() {
    let r = rig(desk(), Mode::Autopilot);
    let events = r.say("press 7, actually never mind.");
    assert!(r.sent().is_empty());
    let said = replies(&events);
    assert!(
        proposals(&events).is_empty() && !said.iter().any(|t| t.contains("model")),
        "it was taken up all the same: {said:?}"
    );
}

#[test]
fn a_control_named_with_correcting_words_is_pressed_by_its_name() {
    let mut d = desk();
    d.elements
        .push(control(31, Role::Button, "No, delete it", 310, 30));
    let r = rig(d, Mode::Autopilot);
    r.say("click No, delete it");
    assert_eq!(r.held().step.acts, [press(31)]);
}

/// The person presses the button themselves while the work waits for them.
#[test]
fn a_step_the_person_did_during_a_pause_is_not_done_again() {
    let mut d = desk();
    d.idle = Some(Duration::ZERO);
    // The first press takes long enough for their input to count as theirs.
    d.slow = Duration::from_millis(400);
    let r = rig(d, Mode::Autopilot);
    r.say("press 1 then press 7");
    assert_eq!(r.sent(), [press(digit(1))], "it yields before the second");
    {
        let mut d = r.desk.desk();
        d.append(DISPLAY, "7");
        d.slow = Duration::ZERO;
        d.idle = Some(Duration::from_secs(3600));
    }
    // Longer than the quiet it waits for.
    std::thread::sleep(Duration::from_millis(900));
    r.heard();
    assert_eq!(r.sent(), [press(digit(1))]);
}
