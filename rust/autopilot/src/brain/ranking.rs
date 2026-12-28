//! Which controls of a crowded screen a model is offered, and what is decided
//! about a request no rule covers.

use super::desk::*;
use super::*;
use serde_json::json;

/// A hundred and twenty rows and one more control.
fn crowded(last: Element) -> Vec<Element> {
    let mut all: Vec<Element> = (1..=120)
        .map(|id| control(id, Role::Item, &format!("Row {id}")))
        .collect();
    all.push(Element { id: 121, ..last });
    all
}

/// Whether deciding `part` presses `name` or offers it to the model.
fn reaches(elements: Vec<Element>, part: &str, name: &str) -> bool {
    let mut desk = Desk::new("Test", elements);
    let stub = desk.model(json!({"id": "none"}));
    let decided = desk.think(part);
    eprintln!(
        "RANK {part}: {decided} {:?}",
        stub.chats().first().map(|c| c.body["messages"].to_string())
    );
    decided == format!("press {name}")
        || stub
            .chats()
            .iter()
            .any(|c| c.body["messages"].to_string().contains(name))
}

#[test]
fn a_control_that_says_the_same_in_other_words_reaches_the_model() {
    let off = control(0, Role::Button, "Log Off");
    assert!(reaches(crowded(off), "sign out", "Log Off"));
}

#[test]
fn filler_words_do_not_outrank_a_real_match() {
    let mut elements: Vec<Element> = (1..=60)
        .map(|id| control(id, Role::Button, &format!("the one in the {id}")))
        .collect();
    elements.push(control(61, Role::Button, "Archive"));
    assert!(reaches(
        elements,
        "archive the thing in the middle",
        "Archive"
    ));
}

#[test]
fn a_text_field_on_a_large_page_stays_in_reach() {
    let field = control(0, Role::Field, "Szukaj");
    assert!(reaches(crowded(field), "get me flights", "Szukaj"));
}

#[test]
fn a_target_far_down_a_crowded_screen_is_still_found() {
    let zebra = control(0, Role::Button, "Zebra");
    assert!(reaches(crowded(zebra), "tap the odd widget", "Zebra"));
}

#[test]
fn a_later_part_finds_a_target_far_down_the_screen_too() {
    let like = control(0, Role::Button, "Like");
    assert!(reaches(crowded(like), "give the plan a thumbs up", "Like"));
}

#[test]
fn a_click_no_word_matches_still_finds_the_control() {
    let elements = buttons(&["Archive", "Zebra"]);
    assert!(reaches(elements, "click the zebra picture there", "Zebra"));
}

#[test]
fn what_nothing_on_screen_does_is_declined() {
    let mut desk = Desk::new("Test", buttons(&["Archive", "Zebra"]));
    let _stub = desk.model(json!({"id": "none"}));
    let decided = desk.think("book me a flight to Rome");
    assert!(idle(&decided) || decided.starts_with("error"), "{decided}");
}
