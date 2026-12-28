//! What a request turns into: typing only what was given, opening only what was
//! asked to be opened, shortcuts said in plain words, and controls named with no
//! verb.

use super::desk::{control, here, idle, Desk};
use super::*;
use serde_json::json;

/// A page in a browser: two menus, the address bar, the page's own search box,
/// a button and a link.
fn page() -> Desk {
    Desk::new(
        "Safari",
        vec![
            control(1, Role::Menu, "Apple"),
            control(2, Role::Menu, "File"),
            control(3, Role::Field, "Search Google or enter address"),
            control(4, Role::Field, "Search the web"),
            control(5, Role::Button, "Search"),
            control(6, Role::Link, "Weather"),
        ],
    )
}

/// The same page with the caret in the address bar.
fn focused() -> Desk {
    let mut desk = page();
    desk.screen.elements[2].focused = true;
    desk
}

fn typed(line: &str) -> bool {
    line.split([',', '/'])
        .any(|a| a.trim().starts_with("type "))
}

#[test]
fn only_text_that_was_given_is_typed() {
    let mut desk = focused();
    desk.check(&[
        ("type hello", "type hello"),
        ("type hello world", "type hello world"),
        ("type \"hello world\"", "type hello world"),
    ]);
    for request in [
        "focus the search field",
        "put the caret in the URL box",
        "type in the address bar",
        "Search the web for pizza",
        "open calculator",
    ] {
        desk.fresh();
        let got = desk.say(request);
        assert!(!typed(&got), "{request:?} typed: {got}");
    }
    // The address given with "fill in" is text that was given.
    desk.fresh();
    assert_eq!(
        desk.say("fill in the address bar with google.com"),
        "reach Search Google or enter address, type google.com"
    );
}

/// Whether the act only goes to this control.
fn goes(got: &str, name: &str) -> bool {
    got == format!("press {name}") || got == format!("reach {name}")
}

#[test]
fn focusing_the_search_field_types_nothing() {
    let got = page().say("focus the search field");
    assert!(goes(&got, "Search the web"), "{got}");
}

#[test]
fn putting_the_caret_in_a_box_presses_a_field() {
    let got = page().say("put the caret in the URL box");
    assert!(goes(&got, "Search Google or enter address"), "{got}");
}

#[test]
fn typing_in_a_bar_with_no_text_goes_to_the_bar() {
    let got = page().say("type in the address bar");
    assert!(goes(&got, "Search Google or enter address"), "{got}");
}

#[test]
fn text_for_a_field_that_is_not_there_is_not_typed_elsewhere() {
    let request = "write a shopping list into the notes field";
    for mut desk in [page(), focused()] {
        let got = desk.say(request);
        assert!(idle(&got), "{got}");
    }
}

#[test]
fn filling_a_named_bar_goes_to_that_bar() {
    page().check(&[(
        "fill in the address bar with google.com",
        "reach Search Google or enter address, type google.com",
    )]);
}

#[test]
fn entering_into_the_search_box_uses_the_pages_own() {
    page().check(&[(
        "enter 42 into the search box",
        "reach Search the web, type 42",
    )]);
}

#[test]
fn quoted_text_is_what_is_typed() {
    focused().check(&[("type \"hello world\"", "type hello world")]);
}

#[test]
fn searching_for_something_types_it_into_the_page() {
    let got = page().say("search for pizza");
    assert!(got.contains("type pizza"), "{got}");
}

#[test]
fn a_search_goes_into_the_sites_own_box_and_is_sent() {
    let shop = control(1, Role::Field, "Szukaj na Shop.pl");
    let mut desk = Desk::new("Safari", vec![shop]);
    desk.check(&[
        (
            "Search for an iPhone.",
            "reach Szukaj na Shop.pl, type iPhone, keys enter",
        ),
        (
            "look up USB-C charger",
            "reach Szukaj na Shop.pl, type USB-C charger, keys enter",
        ),
    ]);
}

#[test]
fn a_field_that_is_not_there_is_not_guessed() {
    let button = control(1, Role::Button, "Search");
    Desk::new("Safari", vec![button]).check(&[("focus the search field", "-")]);
}

#[test]
fn only_an_opening_verb_opens() {
    let mut desk = page();
    desk.check(&[
        ("open calculator", "open calculator"),
        ("launch safari", "say"),
        ("switch to my email", "open mail"),
        ("show me a map", "open maps"),
    ]);
    for request in [
        "show me the apple menu",
        "show the apple menu",
        "quit calculator",
        "exit mail",
        "close safari",
        "my email",
    ] {
        desk.fresh();
        let got = desk.say(request);
        // Quitting an application may bring it forward first.
        let quits = request.starts_with("quit") || request.starts_with("exit");
        assert!(
            quits || !got.starts_with("open "),
            "{request:?} opened: {got}"
        );
    }
}

#[test]
fn what_is_to_be_shown_is_on_the_screen_not_an_application() {
    page().check(&[
        ("show me the apple menu", "press Apple"),
        ("show the apple menu", "press Apple"),
        ("Show me the Apple menu.", "press Apple"),
        ("show me a map", "open maps"),
        ("open safari", "say"),
    ]);
}

#[test]
fn a_thing_to_show_that_is_not_there_asks_for_no_application() {
    let got = page().say("show me the tab overview");
    assert!(idle(&got), "{got}");
}

#[test]
fn show_me_with_no_article_means_what_is_on_the_screen() {
    let mut desk = page();
    desk.screen
        .elements
        .push(control(7, Role::Button, "Google Event"));
    desk.screen
        .elements
        .push(control(8, Role::Link, "google.com"));
    desk.check(&[
        ("Show me Google Event", "press Google Event"),
        ("Show me. Google Event.", "press Google Event"),
        ("show me google.com", "press google.com"),
        ("show me Safari", "say"),
        ("show me my email", "open mail"),
        ("show me an example", "-"),
    ]);
}

const REVIEW: &str = "Design Review. Starts on 28 December 2026 at 12:00 and ends at 13:00.";

fn week() -> Desk {
    Desk::new(
        "Calendar",
        vec![
            control(1, Role::Button, REVIEW),
            control(
                2,
                Role::Button,
                "Team Sync. Starts on 29 December 2026 at 10:00.",
            ),
            control(
                3,
                Role::Button,
                "Team Sync. Starts on 30 December 2026 at 10:00.",
            ),
        ],
    )
}

#[test]
fn an_event_is_named_by_the_start_of_its_label() {
    week().check(&[("click Design Review", &format!("press {REVIEW}"))]);
    Desk::new("Mail", vec![control(1, Role::Tab, "Inbox - Mail (tab)")])
        .check(&[("click Mail", "-")]);
}

#[test]
fn show_me_an_event_points_at_it() {
    let shown = format!("point {REVIEW}");
    let mut desk = week();
    desk.check(&[
        ("Show me Design Review", &shown),
        ("Show me. Design Review.", &shown),
        ("show me the design review", &shown),
        ("click Design Review", &format!("press {REVIEW}")),
        ("show me Team Sync", "ask"),
        ("show me Lunch", "-"),
    ]);
}

#[test]
fn asking_to_compose_presses_the_new_message_button() {
    let mail = || {
        Desk::new(
            "Mail",
            vec![
                control(1, Role::Button, "New Message"),
                control(2, Role::Button, "Reply"),
                control(3, Role::Button, "Delete"),
            ],
        )
    };
    mail().check(&[
        ("compose new message", "press New Message"),
        ("Compose new message.", "press New Message"),
        ("Create new message.", "press New Message"),
        ("write a new email", "press New Message"),
        ("compose an email", "press New Message"),
        ("start a new mail", "press New Message"),
    ]);
    mail().check(&[
        ("compose", "-"),
        ("delete a message", "-"),
        ("create a new folder", "-"),
    ]);
}

#[test]
fn a_menu_asked_to_be_shown_is_opened() {
    page().check(&[
        ("show me the Apple menu", "press Apple"),
        ("Show the apple menu.", "press Apple"),
        ("show me the File menu", "press File"),
        ("show me the Sparkle menu", "-"),
    ]);
}

#[test]
fn quit_and_close_name_what_they_end() {
    page().check(&[
        ("quit calculator", &here("open calculator; then @quit")),
        ("exit mail", &here("open mail; then @quit")),
        ("close safari", "@quit"),
    ]);
}

#[test]
fn a_bare_quit_quits_what_is_in_front() {
    page().check(&[("quit", "@quit")]);
}

#[test]
fn close_window_closes_the_window() {
    page().check(&[
        ("close window", "@closewindow"),
        ("close the window", "@closewindow"),
    ]);
}

#[test]
fn opening_and_quitting_in_one_breath() {
    page().check(&[(
        "open calculator and quit safari",
        &here("open calculator / @quit"),
    )]);
}

#[test]
fn a_name_with_no_verb_opens_nothing() {
    page().check(&[("my email", "-"), ("shut down safari", "-")]);
}

#[test]
fn opening_by_name_opens() {
    page().check(&[("open notes", "open notes")]);
}

#[test]
fn going_somewhere_in_the_browser_is_its_keys() {
    page().check(&[("go to the previous page", "@back")]);
}

#[test]
fn going_to_the_next_tab_is_its_keys() {
    page().check(&[("go to the next tab", "@nexttab")]);
}

#[test]
fn clearing_a_calculator_is_its_clear_key() {
    let mut desk = Desk::new("Calculator", vec![control(1, Role::Button, "All Clear")]);
    let got = desk.say("clear the calculator");
    assert!(
        got == "keys escape" || got == "press All Clear",
        "clear the calculator: {got}"
    );
}

#[test]
fn shortcuts_said_in_plain_words() {
    Desk::new("TextEdit", Vec::new()).check(&[
        ("select everything", "@selectall"),
        ("save the document", "@save"),
        ("print this", "@print"),
    ]);
}

#[test]
fn copying_the_selection_is_copy() {
    Desk::new("TextEdit", Vec::new()).check(&[("copy the selection", "@copy")]);
}

#[test]
fn zooming_out_a_bit_is_zoom_out() {
    page().check(&[("zoom out a bit", "@zoomout")]);
}

#[test]
fn undo_that_is_undo() {
    Desk::new("TextEdit", Vec::new()).check(&[("undo that", "@undo")]);
}

#[test]
fn making_text_larger_is_zoom_in() {
    Desk::new("TextEdit", Vec::new()).check(&[("make the text larger", "@zoomin")]);
}

#[test]
fn refresh_said_politely_reloads() {
    page().check(&[("refresh the page please", "@reload")]);
}

#[test]
fn a_control_described_with_its_colour_is_pressed() {
    page().check(&[("the blue Search button", "press Search")]);
}

#[test]
fn a_system_control_the_person_did_not_name_is_not_switched_on() {
    let mut desk = page();
    desk.screen
        .elements
        .push(control(7, Role::Menu, "Control Center"));
    desk.check(&[("turn on control center", "press Control Center")]);
}

#[test]
fn a_link_named_with_its_kind_is_pressed() {
    page().check(&[("the weather link", "press Weather")]);
}

#[test]
fn a_model_that_picks_a_related_tab_is_not_followed() {
    let tab = control(1, Role::Tab, "Messages");
    let mut desk = Desk::new("studio", vec![tab]);
    let _model = desk.model(json!({"id": "c1"}));
    let got = desk.think("send a message");
    assert!(
        got.starts_with("ask ") || got.starts_with("say "),
        "a request to send is not a request to open \"Messages\", got {got}"
    );
}

#[test]
fn every_question_asked_back_has_words() {
    let mut desk = page();
    for request in ["weather forecast", "press delete", "the thing", ""] {
        desk.fresh();
        let got = desk.think(request);
        if let Some(question) = got.strip_prefix("ask ") {
            assert!(!question.trim().is_empty(), "{request:?} asked nothing");
        }
    }
}
