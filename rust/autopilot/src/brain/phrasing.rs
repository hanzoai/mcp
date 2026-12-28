//! Names however they are spaced or misheard, polite words around a request,
//! and which quit was asked for.

use super::desk::{control, here, idle, Desk};
use super::*;

const APPS: &[&str] = &[
    "Darkline",
    "TextEdit",
    "Calculator",
    "Notes",
    "Safari",
    "Mail",
    "Visual Studio Code",
];

fn desk() -> Desk {
    Desk::new("studio", Vec::new()).only(APPS)
}

/// Each name means this application, or with `""` none.
fn means(rows: &[(&str, &str)]) {
    let desk = desk();
    let mut wrong = Vec::new();
    for (said, app) in rows {
        let found = desk.found(said, "en");
        let right = match *app {
            "" => found.is_empty(),
            app => found == [app],
        };
        if !right {
            wrong.push(format!("{said:?}: wanted {app:?}, found {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_name_is_found_however_it_is_spaced() {
    means(&[
        ("dark line", "Darkline"),
        ("text edit", "TextEdit"),
        ("Darkline", "Darkline"),
        ("line", ""),
    ]);
}

#[test]
fn a_misheard_name_finds_the_closest_application() {
    means(&[
        ("calculater", "Calculator"),
        ("dark lime", "Darkline"),
        ("the calculator app, please", "Calculator"),
        ("downloads", ""),
        ("documents", ""),
        ("projects", ""),
        ("trash", ""),
        ("the article", ""),
        ("code review", ""),
    ]);
}

#[test]
fn a_polite_request_to_open_needs_no_model() {
    let rows: Vec<(&str, &str)> = [
        "could you open safari please",
        "please open safari",
        "hey open safari",
        "let's open Safari",
        "I want to open Safari.",
        "bring up safari",
        "Can you open Safari for me?",
        "open up safari",
        "take me to safari",
        "Hey Hanzo, open Safari",
    ]
    .iter()
    .map(|r| (*r, "open safari"))
    .collect();
    desk().check(&rows);
}

#[test]
fn what_is_on_the_screen_wins_over_an_application_that_sounds_like_it() {
    desk().check(&[("open calculater", "open calculator")]);
    let button = control(1, Role::Button, "Calculater");
    Desk::new("studio", vec![button])
        .only(APPS)
        .check(&[("open calculater", "press Calculater")]);
}

#[test]
fn a_polite_word_in_text_to_type_is_text() {
    desk().check(&[
        ("please type thank you, please", "type thank you, please"),
        ("type please", "type please"),
        ("Please", "-"),
        ("History of Rome", "-"),
    ]);
}

#[test]
fn the_application_a_longer_request_names_is_opened_unless_told_not() {
    desk().check(&[
        ("I'd rather have Safari open", "open safari"),
        ("don't open safari", "-"),
        ("show safari next to notes", "-"),
        ("my safari", "-"),
    ]);
}

#[test]
fn only_the_application_asked_for_is_quit() {
    let quit = here("@quit");
    for (app, request) in [
        ("Safari", "close safari"),
        ("Safari", "Could you quit Safari, please?"),
        ("Test Fixture", "quit Test Fixture"),
    ] {
        let got = Desk::new(app, Vec::new()).only(APPS).say(request);
        assert_eq!(got, quit, "{request:?} in {app}");
    }
    let got = Desk::new("Calculator", Vec::new())
        .only(APPS)
        .say("open calculator and quit safari");
    assert!(
        got != format!("say Calculator is already in front. / {quit}"),
        "quitting Safari may not land on the application in front: {got}"
    );
    for request in [
        "close this popup",
        "close the window on the left",
        "open safari",
    ] {
        let got = Desk::new("Safari", Vec::new()).only(APPS).say(request);
        assert!(!got.contains(&quit), "{request:?}: {got}");
        assert!(
            request.starts_with("open") || idle(&got),
            "{request:?}: {got}"
        );
    }
}
