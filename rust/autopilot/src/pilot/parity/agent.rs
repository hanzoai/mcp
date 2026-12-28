//! What no one, person or agent, has worked for them.

use super::*;

/// Only other programs are kept out of one; the person's own requests run.
#[test]
fn a_password_manager_is_worked_for_the_person() {
    for app in ["keepassxc", "1password", "bitwarden", "seahorse"] {
        let mut d = desk();
        d.windows = vec![window(1, app, true)];
        let r = rig(d, Mode::Autopilot);
        r.say("press 7");
        assert_eq!(r.sent(), [press(digit(7))], "{app}");
        assert!(r.pending().is_empty(), "{app}: {:?}", r.pending());
    }
}

#[test]
fn a_password_manager_over_the_target_keeps_the_act_back() {
    let mut d = desk();
    d.windows.insert(0, window(2, "keepassxc", false));
    let r = rig(d, Mode::Autopilot);
    r.say("press 7");
    assert!(
        !r.sent().iter().any(|a| hits(a, digit(7))),
        "{:?}",
        r.sent()
    );
}

/// The person who says "press Return" means it.
#[test]
fn the_persons_own_return_is_pressed() {
    let r = rig(desk(), Mode::Autopilot);
    r.say("press Return");
    assert_eq!(r.sent(), [keys(&["enter"])]);
}

#[test]
fn the_persons_own_typing_in_an_editor_runs() {
    let mut d = desk();
    d.windows = vec![window(1, "code", true)];
    d.element(DISPLAY).expect("display").focused = true;
    let r = rig(d, Mode::Autopilot);
    r.say("type hello");
    assert_eq!(r.sent(), [typed("hello")]);
}
