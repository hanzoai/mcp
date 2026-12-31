//! The same request in the words people use for it: closing and quitting,
//! polite words, tabs, lists of keys, and what is said not to be done.

use super::desk::{here, idle, Desk};
use super::*;

fn front(app: &str) -> Desk {
    Desk::new(app, Vec::new())
}

/// Whether a line closes a tab or a window, or quits.
fn closes(got: &str) -> bool {
    [here("@closewindow"), here("@closetab"), here("@quit")]
        .iter()
        .any(|keys| got.contains(keys.as_str()))
}

#[test]
fn closing_a_tab_or_a_window_never_quits() {
    front("Safari").check(&[
        ("close this tab", "@closetab"),
        ("close this tab please", "@closetab"),
        ("close that tab", "@closetab"),
        ("close the current tab", "@closetab"),
        ("Close the tab, thanks.", "@closetab"),
        ("Could you close this tab for me?", "@closetab"),
        ("close this window", "@closewindow"),
        ("close that window please", "@closewindow"),
        ("close the current window", "@closewindow"),
    ]);
}

#[test]
fn closing_the_front_applications_window_by_its_name() {
    let mut wrong = Vec::new();
    for app in [
        "Activity Monitor",
        "Safari",
        "Finder",
        "TextEdit",
        "Google Chrome",
    ] {
        let mut desk = front(app);
        for article in ["", "this ", "that ", "the ", "current ", "the current "] {
            let request = format!("close {article}{app} window");
            desk.fresh();
            let got = desk.say(&request);
            if got != here("@closewindow") {
                wrong.push(format!("{request:?}: {got:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_window_of_another_application_is_not_closed_here() {
    let mut wrong = Vec::new();
    for (request, app) in [
        ("close the Finder window", "Safari"),
        ("close the Safari window", "Finder"),
        ("close the Notes window", "Activity Monitor"),
        ("close the Activity Monitor window", "TextEdit"),
        ("close the Google Chrome window", "Safari"),
    ] {
        let got = front(app).say(request);
        if closes(&got) {
            wrong.push(format!("{request:?} in {app}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_window_described_another_way_is_not_closed_blindly() {
    let mut desk = front("Safari");
    desk.check(&[
        ("close the other window", "-"),
        ("close the left window", "-"),
        ("close the second window", "-"),
        ("close every window", "-"),
        ("close all but this window", "-"),
        ("close the sidebar in this window", "-"),
        (
            "close this tab and open a new window",
            "@closetab / @newwindow",
        ),
        (
            "close Notes and close this window",
            &here("open notes; then @quit / @closewindow"),
        ),
        ("close Safari and open a new window", "@quit / @newwindow"),
        (
            "close this tab and close the window",
            "@closetab / @closewindow",
        ),
    ]);
}

#[test]
fn a_window_with_no_name_is_the_front_one() {
    front("Safari").check(&[
        ("close window", "@closewindow"),
        ("close this window", "@closewindow"),
        ("close that window", "@closewindow"),
        ("close the current window", "@closewindow"),
    ]);
}

#[test]
fn closing_a_named_window_is_not_quitting() {
    for request in [
        "close Activity Monitor window",
        "close this Safari window",
        "close the current Finder window",
    ] {
        let got = front("studio").say(request);
        assert!(!got.contains(&here("@quit")), "{request:?}: {got}");
    }
    for request in [
        "close Activity Monitor",
        "close this popup",
        "close the window on the left",
    ] {
        let got = front("studio").say(request);
        assert!(got != here("@closewindow"), "{request:?}: {got}");
    }
}

#[test]
fn a_name_that_is_no_application_quits_nothing() {
    front("Safari").check(&[
        ("close this popup", "-"),
        ("close the window on the left", "-"),
        ("quit whatever this is", "-"),
        ("close the sidebar please", "-"),
    ]);
    let got = front("Safari").say("scroll down and close this popup");
    assert!(!closes(&got), "{got}");
}

#[test]
fn what_follows_opening_is_left_when_it_closes_no_application() {
    let got = front("Safari").say("open calculator and close this popup");
    let (first, rest) = got.split_once(" / ").unwrap_or((&got, ""));
    assert_eq!(first, "open calculator");
    assert!(!rest.is_empty() && idle(rest), "{got}");
}

#[test]
fn quitting_the_application_in_front() {
    front("Safari").check(&[
        ("quit", "@quit"),
        ("quit this app", "@quit"),
        ("close the app please", "@quit"),
    ]);
}

#[test]
fn polite_words_after_a_command_change_nothing() {
    front("Safari").check(&[
        ("go back please", "@back"),
        ("Go back, please.", "@back"),
        ("new tab please", "@newtab"),
        ("copy that please", "@copy"),
        ("undo please", "@undo"),
        ("save this, thanks", "@save"),
        ("Reload!", "@reload"),
        ("press return please", "keys enter"),
        ("press the", "-"),
        ("press !", "keys !"),
        ("find invoice on this page please", "@find, type invoice"),
    ]);
}

#[test]
fn scrolling_finding_and_stopping_take_polite_words() {
    let mut desk = front("Safari");
    desk.check(&[
        ("scroll down please", "scroll -5"),
        ("scroll down, thanks", "scroll -5"),
        ("scroll down!", "scroll -5"),
        ("Scroll down for me?", "scroll -5"),
        ("find invoice on this page please", "@find, type invoice"),
        ("stop please", "-"),
        ("scroll down please and go back please", "scroll -5 / @back"),
    ]);
}

#[test]
fn typed_text_keeps_its_polite_words() {
    front("Safari").check(&[
        ("type yes please", "type yes please"),
        ("type please", "type please"),
        ("type Are you there?", "type Are you there?"),
    ]);
}

#[test]
fn tabs_and_windows_by_their_usual_names() {
    front("Safari").check(&[
        ("go to the next tab", "@nexttab"),
        ("switch to the next tab", "@nexttab"),
        ("next tab please", "@nexttab"),
        ("go to the previous tab", "@prevtab"),
        ("open another tab", "@newtab"),
        ("open a new window", "@newwindow"),
        ("new window please", "@newwindow"),
    ]);
}

#[test]
fn a_new_window_is_not_a_new_message() {
    // Mail has the same keys for a new window as everything else.
    front("Mail").check(&[("open a new window", "@newwindow")]);
    front("Finder").check(&[("open a new window", "@newwindow")]);
}

#[test]
fn several_keys_are_pressed_one_by_one() {
    let each = "keys 7, keys 8, keys 9";
    front("Calculator").check(&[
        ("press 7, 8, 9", each),
        ("press 7 8 9", each),
        ("press 7, 8 and 9 please", each),
        ("Press 789.", each),
    ]);
}

#[test]
fn keys_are_part_of_a_longer_request() {
    front("Safari").check(&[("press 7, 8 then go back", "keys 7, keys 8 / @back")]);
}

#[test]
fn words_that_are_no_key_press_no_key() {
    front("studio").check(&[("press save", "-"), ("press the blue button", "-")]);
}

#[test]
fn a_no_is_not_read_as_a_command() {
    front("Safari").check(&[
        ("don't close this tab", "-"),
        ("No, don't close this tab please", "-"),
    ]);
}

#[test]
fn a_window_takes_the_size_asked_for() {
    let mut desk = front("Safari");
    let mut wrong = Vec::new();
    for (request, w, h) in [
        ("can you resize this window to be about half as wide?", 500, 800),
        ("make this window smaller", 800, 640),
        ("make the window a bit wider", 1100, 800),
        ("resize the window to 800 by 600", 800, 600),
        ("resize the window to 800x600", 800, 600),
        ("make the window 50% smaller", 500, 400),
        ("shrink this window", 800, 640),
        ("make my window twice as tall, please", 1000, 1080),
        ("make the window half the size of the screen", 960, 540),
    ] {
        desk.fresh();
        let rect = Rect { x: 0, y: 0, w, h };
        let wanted = format!("{:?}", Act::Place { window: 1, rect });
        let got = desk.say(request);
        if got != wanted {
            wrong.push(format!("{request:?}: wanted {wanted}, got {got}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    desk.check(&[
        ("don't make the window smaller", "-"),
        ("how do I make this window smaller?", "-"),
        ("make the window color darker", "-"),
        ("set the window title to 2", "-"),
        ("narrow the search", "-"),
    ]);
}

#[test]
fn a_site_is_opened_and_searched_by_its_name() {
    front("Safari").check(&[
        ("open google", "open https://www.google.com"),
        ("open my github", "open https://github.com"),
        (
            "search wikipedia for otters",
            "open https://en.wikipedia.org/w/index.php?search=otters",
        ),
    ]);
}

#[test]
fn a_thing_to_do_is_not_an_application_to_open() {
    let mut desk = front("Safari");
    desk.install(&["Time Machine", "App Store", "TextEdit"]);
    desk.check(&[
        ("learn piano", "-"),
        ("schedule a meeting", "-"),
        ("start the timer", "-"),
        ("open the appearance", "-"),
    ]);
}
