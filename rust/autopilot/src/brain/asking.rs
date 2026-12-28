//! Questions about the screen, which are answered and never acted on, and
//! requests about what is under the pointer.

use super::desk::*;
use super::*;
use serde_json::json;

fn screen_of_mail() -> Desk {
    Desk::new(
        "Mail",
        buttons(&["Inbox", "Reminders", "Notes", "Search", "Login", "Download"]),
    )
}

/// Every one of these is a question.
fn questions(asked: &[&str]) {
    let mut desk = screen_of_mail();
    let mut wrong = Vec::new();
    for request in asked {
        desk.fresh();
        let got = desk.say(request);
        if got != "question" {
            wrong.push(format!("{request:?}: got {got:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// None of these is one.
fn commands(asked: &[&str]) {
    let mut desk = screen_of_mail();
    let mut wrong = Vec::new();
    for request in asked {
        desk.fresh();
        let got = desk.say(request);
        if got == "question" {
            wrong.push(format!("{request:?} is taken for a question"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn asking_to_be_told_is_a_question() {
    questions(&[
        "What is on this screen?",
        "What notes do I have?",
        "Read me my reminders",
        "List my reminders",
        "Do I have any messages?",
        "Can you tell me my reminders?",
        "What is my bank balance?",
        "What emails do I have?",
        "do I have any emails",
        "read me my notes",
        "please read my notes",
        "list my reminders",
        "who emailed me",
    ]);
}

#[test]
fn a_question_about_what_is_there_is_answered_not_clicked() {
    questions(&[
        "there's any release notes video?",
        "there\u{2019}s any release notes video",
        "there is a login button",
        "is there a search bar",
        "are there unread emails",
        "what's on screen",
        "what is the title",
        "who sent this",
        "when does this end",
        "how do I save",
        "do i have mail",
        "does it support pdf",
        "can you tell me the title",
        "Is there a login button?",
    ]);
}

#[test]
fn a_request_to_do_something_is_not_a_question() {
    commands(&[
        "open FooApp",
        "open nonexistent video?",
        "click Search",
        "can you click Search?",
        "do that one",
        "however click Search",
        "press 7",
        "book me a flight to Rome",
        "read more",
        "read the full article",
        "list view",
        "open my notes",
        "tell Sam I am late",
    ]);
}

#[test]
fn questions_in_other_languages_are_questions() {
    questions(&[
        "Jakie mam przypomnienia?",
        "Przeczytaj moje notatki",
        "¿Qué recordatorios tengo?",
        "Lee mis notas, por favor",
    ]);
}

#[test]
fn a_question_reaches_the_model_with_the_screen() {
    let mut desk = Desk::new(
        "Reminders",
        vec![control(1, Role::Text, "Call the plumber")],
    );
    let stub = desk.model(json!({"answer": "Call the plumber."}));
    assert_eq!(
        desk.think("What reminders do I have?"),
        "say Call the plumber."
    );
    let sent = stub.chats()[0].body["messages"].to_string();
    assert!(
        (sent.contains("image_url") || sent.contains("Call the plumber"))
            && sent.contains("What reminders do I have?"),
        "{sent}"
    );
}

#[test]
fn asking_where_a_control_is_points_at_it_and_presses_nothing() {
    screen_of_mail().check(&[("where is the download button", "point Download")]);
}

#[test]
fn a_request_that_names_nothing_to_do_acts_on_nothing() {
    let mut desk = screen_of_mail();
    let _stub = desk.model(json!({"id": "none"}));
    for request in [
        "do the thing",
        "I want to write an email",
        "What about that one?",
        "Do the usual",
    ] {
        desk.fresh();
        let got = desk.think(request);
        assert!(
            !["press ", "open ", "keys ", "click ", "type "]
                .iter()
                .any(|a| got.starts_with(a)),
            "{request}: {got}"
        );
    }
}

#[test]
fn a_control_far_down_a_long_bar_is_pressed_by_its_name() {
    let mut elements: Vec<Element> = (1..=51)
        .map(|id| control(id, Role::Button, &format!("Toolbar {id}")))
        .collect();
    elements.push(control(52, Role::Button, "Contact"));
    let mut desk = Desk::new("Safari", elements);
    assert_eq!(desk.say("click the contact button"), "press Contact");
}

/// A desk with the pointer over `name`, the second of two buttons.
fn pointing(name: &str) -> Desk {
    let mut desk = Desk::new("Notes", buttons(&["Mute", name]));
    desk.look.pointer = Some(desk.screen.elements[1].rect.center());
    desk
}

#[test]
fn a_request_to_click_what_is_under_the_pointer_presses_it() {
    let mut desk = pointing("Share");
    let mut wrong = Vec::new();
    for request in [
        "Click this.",
        "click here",
        "Click right here!",
        "press this button",
        "Could you click on this, please?",
        "click this one",
        "click this icon",
        "click what's under the mouse",
        "click the button under my cursor",
        "tap this",
        "select this row",
    ] {
        desk.fresh();
        let got = desk.say(request);
        if got != "press Share" {
            wrong.push(format!("{request:?}: got {got:?}"));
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
fn a_question_about_what_is_under_the_pointer_names_it() {
    let mut desk = pointing("Share");
    let mut wrong = Vec::new();
    for request in [
        "What does this do?",
        "what is this",
        "What's this?",
        "What's this button for?",
        "What does this icon do?",
        "what is this button called",
        "What am I pointing at?",
        "what am I hovering over",
        "explain this button",
        "What is under the mouse?",
        "What's under my cursor?",
    ] {
        desk.fresh();
        let got = desk.say(request);
        if !(got.starts_with("say ") && got.contains("Share")) {
            wrong.push(format!("{request:?}: got {got:?}"));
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
fn what_names_something_else_is_not_about_the_pointer() {
    let mut desk = pointing("Zebra");
    let mut wrong = Vec::new();
    for request in [
        "click this email",
        "click that",
        "click it",
        "click",
        "what is this page about",
        "What is this about?",
        "what does this error mean",
        "What does this do to my files?",
        "press this key",
        "type hello here",
        "what is the time",
        "open this",
        "what's here",
        "what do you do",
        "select all",
        "what does it do",
        "explain this page",
        "delete this",
        "here",
        "this",
        "what is this email",
    ] {
        desk.fresh();
        let got = desk.say(request);
        if got.contains("Zebra") {
            wrong.push(format!("{request:?}: got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_disabled_control_under_the_pointer_is_not_clicked() {
    let mut desk = pointing("Share");
    desk.screen.elements[1].enabled = false;
    let got = desk.say("click this");
    assert!(idle(&got), "{got}");
}
