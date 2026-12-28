//! Nothing is pressed through another application's window.

use super::*;

/// Puts a window of `app` over the whole of the application's own, unfocused,
/// as a popover or a floating panel is.
fn covered(app: &str) -> Desk {
    let mut d = desk();
    d.windows.insert(0, window(2, app, false));
    d
}

#[test]
fn a_control_under_another_applications_window_is_not_pressed() {
    let r = rig(covered("music"), Mode::Autopilot);
    let events = r.say("press 7");
    assert!(
        !r.sent().iter().any(|a| hits(a, digit(7))),
        "sent under the window: {:?}",
        r.sent()
    );
    let said = format!("{events:?}");
    assert!(
        said.contains("music"),
        "what covers it is not named: {said}"
    );
}

#[test]
fn the_docks_clear_window_is_not_in_the_way() {
    let r = rig(covered("Dock"), Mode::Autopilot);
    r.say("press 7");
    assert_eq!(r.sent(), [press(digit(7))]);
}

#[test]
fn the_applications_own_menu_is_not_in_the_way() {
    let mut d = desk();
    let mut menu = window(2, "calculator", false);
    menu.pid = PID;
    d.windows.insert(0, menu);
    let r = rig(d, Mode::Autopilot);
    r.say("press 7");
    assert_eq!(r.sent(), [press(digit(7))]);
}
