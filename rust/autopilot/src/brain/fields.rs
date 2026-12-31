//! Text into the field a request names.

use super::desk::*;
use super::*;
use serde_json::json;

fn fields(names: &[&str]) -> Desk {
    let elements = (1..)
        .zip(names)
        .map(|(id, name)| control(id, Role::Field, name))
        .collect();
    Desk::new("Safari", elements)
}

/// Each request must act on the pieces given, or, with none, type nothing.
fn typing(desk: &mut Desk, rows: &[(&str, &[&str])]) {
    let mut wrong = Vec::new();
    for (request, pieces) in rows {
        desk.fresh();
        let got = desk.say(request);
        let fine = if pieces.is_empty() {
            !got.split(" / ")
                .any(|p| p.starts_with("type ") || p.contains(", type "))
        } else {
            pieces.iter().all(|p| got.contains(p))
        };
        if !fine {
            wrong.push(format!("{request:?}: wanted {pieces:?}, got {got:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn a_request_that_names_the_field_gives_its_text_and_the_field() {
    let mut desk = fields(&["Street", "City", "First name", "Title", "Search", "Address"]);
    typing(
        &mut desk,
        &[
            (
                "Type 12 Oak Road in the street field",
                &["Street", "type 12 Oak Road"],
            ),
            ("Berlin in the city field", &["City", "type Berlin"]),
            (
                "fill in the first name field with Marta",
                &["First name", "type Marta"],
            ),
            (
                "write \"now, then\" into the title box",
                &["Title", "type now, then"],
            ),
            ("click the search field", &[]),
            ("put the cursor in the address box", &[]),
        ],
    );
}

#[test]
fn the_recipient_and_subject_come_from_the_words_around_them() {
    let mut desk = fields(&["To", "Subject"]);
    typing(
        &mut desk,
        &[
            (
                "Write a new email to Dana with the subject Lunch",
                &["type Dana", "type Lunch"],
            ),
            ("Forward the shipping confirmation to Sam", &["type Sam"]),
            ("Reply to the invoice email", &[]),
            ("Add call mom to my reminders", &[]),
        ],
    );
}

#[test]
fn two_fields_are_filled_in_turn() {
    let goal = "Type Oak Road in the street field and Berlin in the city field";
    assert_eq!(split(goal).len(), 2);
    assert_eq!(
        split("Type salt and pepper in the title field and click Save"),
        ["Type salt and pepper in the title field", "click Save"]
    );
    let said = fields(&["Street", "City"]).say(goal);
    let (first, second) = said.split_once(" / ").expect("two parts");
    assert!(
        first.contains("Street") && first.contains("type Oak Road"),
        "{said}"
    );
    assert!(
        second.contains("City") && second.contains("type Berlin"),
        "{said}"
    );
    let alone = fields(&["Street"]).say(goal);
    assert!(!alone.contains("type Berlin"), "{alone}");
}

#[test]
fn the_field_named_is_the_one_typed_into() {
    let mut desk = fields(&["smart search field", "City"]);
    typing(
        &mut desk,
        &[
            ("enter Berlin in the city field", &["City", "type Berlin"]),
            ("enter Berlin in the country field", &[]),
        ],
    );
    let focused = desk.say("focus the smart search field");
    assert!(focused.contains("smart search field"), "{focused}");
    let mut two = fields(&["First name", "Last name"]);
    typing(&mut two, &[("type Ann in the name field", &[])]);
}

#[test]
fn an_ordinary_field_or_a_pages_search_beats_the_address_bar() {
    let mut desk = fields(&["Address and search bar", "Search", "Add a comment"]);
    typing(
        &mut desk,
        &[
            (
                "type mugs into the search field",
                &["reach Search,", "type mugs"],
            ),
            (
                "type hello into the address bar",
                &["Address and search bar"],
            ),
        ],
    );
    let mut phones = fields(&["Phone country code", "Phone number"]);
    typing(
        &mut phones,
        &[
            (
                "type 5 into the phone field",
                &["reach Phone number,", "type 5"],
            ),
            (
                "type 48 into the phone country code field",
                &["Phone country code", "type 48"],
            ),
        ],
    );
}

#[test]
fn a_new_folder_comes_from_the_file_menu() {
    let mut desk = Desk::new("Finder", vec![control(1, Role::Menu, "File")]);
    let said = desk.say("Create a new folder called Taxes");
    assert!(said.starts_with("press File"), "{said}");
}

/// Whether a model that picks `id` gets `name` pressed for `part`.
fn pressed(app: &str, role: Role, name: &str, part: &str) -> String {
    let mut desk = Desk::new(app, vec![control(1, role, name)]);
    let _stub = desk.model(json!({"id": "c1"}));
    desk.think(part)
}

#[test]
fn nothing_new_is_made_that_was_not_asked_for() {
    let said = pressed(
        "Safari",
        Role::Button,
        "New issue",
        "Open the issue about the crash",
    );
    assert_ne!(said, "press New issue");
    let title = pressed(
        "Safari",
        Role::Link,
        "Add dark mode",
        "Open the pull request about dark mode",
    );
    assert_eq!(title, "press Add dark mode");
}

#[test]
fn a_field_that_only_shares_a_word_is_not_typed_into() {
    let names = ["Title", "Billing City", "Last Name", "Office Phone", "Product Code"];
    typing(
        &mut fields(&names),
        &[
            ("type Cedar in the shipping city field", &[]),
            ("type Ada in the first name field", &[]),
            ("type 1 in the mobile phone field", &[]),
            ("type 2 in the postal code field", &[]),
        ],
    );
    typing(
        &mut fields(&["Search or enter website name"]),
        &[("type Cedar Lane in the shipping address field", &[])],
    );
}

#[test]
fn a_field_with_a_shorter_label_is_the_one_meant() {
    typing(
        &mut fields(&["Email", "Phone", "ZIP", "Billing City"]),
        &[
            (
                "type a@b.c in the email address field",
                &["reach Email,", "type a@b.c"],
            ),
            ("type 5 in the phone number field", &["reach Phone,", "type 5"]),
            ("type 9 in the zip code field", &["reach ZIP,", "type 9"]),
            ("type 9 in the shipping city field", &[]),
        ],
    );
}
