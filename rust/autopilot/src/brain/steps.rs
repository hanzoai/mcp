//! Keys asked for among other steps, exact and quoted names, and where a point
//! in a picture lands on the screen.

use super::desk::*;
use super::*;
use serde_json::json;

/// Return and enter are one key.
fn entered(said: &str) -> String {
    said.replace("keys return", "keys enter")
}

#[test]
fn a_key_asked_for_after_another_step_is_pressed_without_a_model() {
    let mut desk = Desk::new(
        "Safari",
        vec![control(1, Role::Field, "smart search field")],
    );
    let said = entered(&desk.say("type amazon.com in the smart search field and press Return"));
    assert!(
        said.contains("type amazon.com") && said.ends_with("/ keys enter"),
        "{said}"
    );
}

#[test]
fn the_same_key_twice_is_pressed_twice() {
    let mut desk = Desk::new("Safari", buttons(&["Name", "City"]));
    assert_eq!(
        desk.say("click Name, press tab, click City and press tab"),
        "press Name / keys tab / press City / keys tab"
    );
}

#[test]
fn only_keys_that_exist_are_keys() {
    let mut desk = Desk::new("Safari", buttons(&["Save"]));
    let mut wrong = Vec::new();
    for (request, expected) in [
        ("press Return", "keys enter"),
        ("hit the enter key", "keys enter"),
        ("press Save", "press Save"),
    ] {
        desk.fresh();
        let got = entered(&desk.say(request));
        if got != expected {
            wrong.push(format!("{request:?}: wanted {expected:?}, got {got:?}"));
        }
    }
    desk.fresh();
    let got = desk.say("press cmd+t please");
    if got != "keys cmd+t" {
        wrong.push(format!("cmd+t: got {got:?}"));
    }
    desk.fresh();
    let got = desk.say("open Return");
    if got.starts_with("keys") {
        wrong.push(format!("open Return: got {got:?}"));
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_name_is_matched_whole_quoted_first_and_never_when_disabled() {
    let mut desk = Desk::new("Safari", buttons(&["Weather", "Maps", "Search"]));
    desk.check(&[
        ("Click the Search button", "press Search"),
        ("Open \"Weather\"", "press Weather"),
        ("click 'Maps' now", "press Maps"),
        ("Play the video", "-"),
    ]);
    let mut twice = Desk::new("Safari", buttons(&["Search", "Search"]));
    twice.screen.elements[1].role = Role::Link;
    let said = twice.say("search");
    assert!(idle(&said), "{said}");
    let mut off = Desk::new("Safari", buttons(&["Search", "Search"]));
    off.screen.elements[0].enabled = false;
    let (out, _, _) = off.brain.decide("search", &off.screen, &mut off.look);
    assert!(
        matches!(&out, rules::Out::Act { plan, .. } if plan.acts == [Act::Press { element: 2 }])
    );
}

#[test]
fn a_verb_and_its_filler_words_are_not_part_of_the_name() {
    let mut desk = Desk::new("Safari", buttons(&["Weather", "Settings"]));
    desk.check(&[
        ("Open the weather", "press Weather"),
        ("Go to Settings", "press Settings"),
        ("Open a new tab", "@newtab"),
    ]);
    desk.fresh();
    let web = desk.say("Search the web for pizza");
    assert!(
        web.starts_with("open https://") && web.contains("pizza"),
        "{web}"
    );
}

#[test]
fn a_point_in_a_denser_picture_lands_on_the_screen() {
    let mut desk = Desk::new("Safari", Vec::new());
    let _stub = desk.model(json!({"found": true, "x": 20, "y": 30}));
    // The picture is 100 by 80 and the window 1000 by 800.
    assert_eq!(desk.think("click the red icon"), "click 200,300");
}
