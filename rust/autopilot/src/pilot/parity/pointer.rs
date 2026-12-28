//! "This" and "here" are what the mouse is on.

use super::*;

/// The desk with the mouse on the button with number `id`.
fn over(id: u64) -> Desk {
    let mut d = desk();
    let (x, y) = at(id);
    d.pointer = (x + 4, y + 4);
    d
}

#[test]
fn click_this_clicks_the_control_under_the_mouse() {
    let r = rig(over(digit(7)), Mode::Autopilot);
    r.say("Click this.");
    let sent = r.sent();
    assert!(sent.len() == 1 && hits(&sent[0], digit(7)), "{sent:?}");
}

#[test]
fn a_risky_control_under_the_mouse_waits_for_a_yes() {
    let r = rig(over(TRASH), Mode::Autopilot);
    r.say("click here");
    assert!(r.sent().is_empty());
    let held = r.held();
    assert!(hits(&held.step.acts[0], TRASH), "{held:?}");
}

#[test]
fn a_question_about_what_is_under_the_mouse_is_answered_and_clicks_nothing() {
    let r = rig(over(TRASH), Mode::Autopilot);
    let said = replies(&r.say("What does this do?"));
    assert!(r.sent().is_empty());
    assert!(
        said.iter().any(|t| t.contains("Move to Trash")),
        "{said:?}"
    );
}

#[test]
fn over_nothing_click_this_clicks_nothing() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("click this");
    assert!(r.sent().is_empty());
}
