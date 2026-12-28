//! When a request is finished, how it splits into parts, and what is submitted.

use super::desk::*;
use super::goal::{Goal, Next};
use super::*;

/// The steps of a request on a screen that stays as it is, and how it ends.
fn carried(app: &str, names: &[&str], request: &str) -> (Vec<String>, bool) {
    let mut desk = Desk::new(app, buttons(names));
    let mut goal = Goal::new(request);
    let mut done = Vec::new();
    for _ in 0..8 {
        match goal.next(&desk.brain, &desk.screen, &mut desk.look) {
            Ok(Next::Act(plan)) => {
                done.extend(plan.acts.iter().map(|a| match a {
                    Act::Press { element } => format!("press {element}"),
                    Act::Type { text } => format!("type {text}"),
                    other => format!("{other:?}"),
                }));
            }
            Ok(Next::Say(_)) => {}
            Ok(Next::Done(_)) => return (done, true),
            _ => break,
        }
    }
    (done, false)
}

#[test]
fn a_request_is_finished_once_its_own_words_are_done() {
    for (app, request, control) in [
        ("Mail", "Show me my drafts", "Drafts"),
        ("Finder", "Show my documents folder", "Documents"),
        ("Safari", "Star this repository", "Star"),
    ] {
        let (done, finished) = carried(app, &[control], request);
        assert_eq!(
            (done, finished),
            (vec!["press 1".into()], true),
            "{request}"
        );
    }
}

#[test]
fn a_click_that_does_only_part_of_a_request_finishes_nothing() {
    let mut wrong = Vec::new();
    for (app, request, control) in [
        (
            "Mail",
            "Forward the shipping confirmation",
            "Shipping confirmation",
        ),
        (
            "Finder",
            "Copy the newest receipts into a folder",
            "Receipt 1",
        ),
        ("Safari", "Book a table", "Actions"),
        ("Safari", "Open it", "Actions"),
    ] {
        let (done, finished) = carried(app, &[control], request);
        if finished {
            wrong.push(format!("{request:?}: finished after {done:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn another_application_still_to_open_is_not_finished_early() {
    let (done, _) = carried(
        "Finder",
        &["Downloads"],
        "Look at my downloads and then open notes",
    );
    assert_eq!(done.len(), 2, "{done:?}");
}

#[test]
fn a_request_splits_into_parts_but_not_inside_the_text_to_type() {
    assert_eq!(
        split("Open mail and reply to the invoice"),
        ["Open mail", "reply to the invoice"]
    );
    assert_eq!(
        split("Open notes, then add milk and eggs"),
        ["Open notes", "add milk and eggs"]
    );
    assert_eq!(split("Add milk and eggs"), ["Add milk and eggs"]);
    assert_eq!(split("Type \"now and then\""), ["Type \"now and then\""]);
    assert_eq!(
        split("Select receipt 2 and then move it to the trash")[0],
        "Select receipt 2"
    );
}

#[test]
fn a_named_button_is_pressed_after_the_typing_before_it() {
    let mut desk = Desk::new("Test", buttons(&["Search"]));
    desk.screen
        .elements
        .push(control(2, Role::Field, "Name field"));
    let said = desk.say("Type red shoes into the name field and then click search");
    assert!(
        said.contains("type red shoes") && said.ends_with("press Search"),
        "{said}"
    );
}

#[test]
fn a_button_to_be_clicked_is_not_read_as_text_to_type() {
    let mut desk = Desk::new("Test", buttons(&["Add One", "Search"]));
    assert_eq!(
        desk.say("Add one and then click search"),
        "press Add One / press Search"
    );
}

#[test]
fn a_typed_search_is_submitted_and_a_typed_note_is_not() {
    let mut field = control(1, Role::Field, "Search");
    field.focused = true;
    let mut desk = Desk::new("Test", vec![field]);
    let search = desk.say("Search for red shoes");
    assert!(
        search.ends_with("keys enter")
            || search.ends_with("keys return")
            || search.contains("q=red"),
        "{search}"
    );
    desk.fresh();
    assert_eq!(desk.say("Write red shoes"), "type red shoes");
}
