//! What is done to a person's own things, told by the words that are theirs.

use super::desk::*;
use super::*;

fn field(id: u64, name: &str, value: &str) -> Element {
    Element {
        value: Some(value.into()),
        ..control(id, Role::Field, name)
    }
}

fn letters() -> Vec<Element> {
    vec![
        control(1, Role::Button, "New message"),
        control(2, Role::Item, "Anna: Invoice March"),
        control(3, Role::Item, "Ben: Lunch on Friday"),
        control(4, Role::Item, "Carla: Weekly newsletter"),
        control(5, Role::Item, "Trash"),
    ]
}

/// A request carried through: the screen is `next` after its first act.
fn carried(app: &str, first: Vec<Element>, next: Vec<Element>, request: &str) -> [String; 2] {
    let mut desk = Desk::new(app, first);
    let one = desk.say(request);
    desk.screen.elements = next;
    [one, desk.say(request)]
}

#[test]
fn a_thing_is_chosen_by_its_own_words_before_the_deed() {
    Desk::new("Mail", letters()).check(&[
        ("delete the email from Ben", "click Ben: Lunch on Friday"),
        (
            "get rid of Anna's invoice email",
            "click Anna: Invoice March",
        ),
        (
            "archive Carla's newsletter",
            "click Carla: Weekly newsletter",
        ),
        (
            "move the lunch email to the trash",
            "click Ben: Lunch on Friday",
        ),
        ("supprime l'e-mail de Ben", "click Ben: Lunch on Friday"),
        ("usuń wiadomość od Ben", "click Ben: Lunch on Friday"),
        ("elimina el correo de Ben", "click Ben: Lunch on Friday"),
        ("删除 Ben 的邮件", "click Ben: Lunch on Friday"),
    ]);
}

#[test]
fn the_deed_is_done_to_what_was_chosen_and_to_nothing_else() {
    let mut open = letters();
    open.push(control(6, Role::Button, "Delete"));
    open.push(control(7, Role::Button, "Archive"));
    let request = "delete the email from Ben";
    let [first, second] = carried("Mail", letters(), open.clone(), request);
    assert_eq!(first, "click Ben: Lunch on Friday");
    assert_eq!(second, "press Delete");
    // Another letter is open: Ben's is chosen first.
    let mut desk = Desk::new("Mail", open);
    assert_eq!(desk.say(request), "click Ben: Lunch on Friday");
}

#[test]
fn a_place_and_a_wider_command_are_not_the_deed() {
    let request = "delete the email from Ben";
    for name in ["Trash", "Delete account", "Empty trash", "Delete all"] {
        let mut next = letters();
        next.retain(|e| e.name != "Trash");
        let role = if name == "Trash" {
            Role::Item
        } else {
            Role::Button
        };
        next.push(control(9, role, name));
        let [_, second] = carried("Mail", letters(), next, request);
        assert!(!second.contains(name), "{name}: {second}");
    }
}

#[test]
fn a_command_behind_more_actions_is_brought_up_once() {
    let mut next = letters();
    next.push(control(8, Role::Button, "More actions"));
    let mut desk = Desk::new("Mail", letters());
    let request = "archive Carla's newsletter";
    assert_eq!(desk.say(request), "click Carla: Weekly newsletter");
    desk.screen.elements = next.clone();
    assert_eq!(desk.say(request), "press More actions");
    next.push(control(9, Role::Item, "Archive"));
    let mut without = next.clone();
    without.pop();
    desk.screen.elements = without;
    assert!(!desk.say(request).contains("More actions"));
}

#[test]
fn several_things_are_done_one_after_another() {
    let files = || {
        ["report.pdf", "photo.jpg", "old.zip"]
            .iter()
            .zip(1..)
            .map(|(name, id)| control(id, Role::Item, name))
            .collect::<Vec<_>>()
    };
    let mut next = files();
    next.push(control(9, Role::Button, "Move to trash"));
    let request = "chuck old.zip and photo.jpg in the bin";
    let [first, second] = carried("Files", files(), next, request);
    assert_eq!(first, "click old.zip");
    assert_eq!(
        second,
        "press Move to trash; then chuck photo.jpg in the bin"
    );
}

#[test]
fn what_is_named_in_no_row_is_left_to_a_model() {
    let mut desk = Desk::new("Mail", letters());
    for request in ["delete the email from Dora", "delete the email", "pin it"] {
        desk.fresh();
        let got = desk.say(request);
        assert!(idle(&got), "{request}: {got}");
    }
}

#[test]
fn a_box_is_ticked_by_its_words() {
    let on = Element {
        on: Some(true),
        ..control(2, Role::Check, "Call mom")
    };
    let list = vec![
        control(1, Role::Check, "Pay rent"),
        on,
        control(3, Role::Check, "Water plants"),
    ];
    Desk::new("Reminders", list).check(&[
        ("mark Pay rent as done", "press Pay rent"),
        ("oh, tick off watering the plants", "press Water plants"),
        ("mark Call mom as done", "say"),
        ("marca Pay rent como hecho", "press Pay rent"),
        ("把 Pay rent 标记为完成", "press Pay rent"),
    ]);
}

#[test]
fn a_new_thing_is_filled_in_and_kept() {
    let empty = vec![
        field(1, "New reminder", ""),
        control(2, Role::Button, "Add"),
    ];
    let request = "remind me to ring the vet";
    let [first, second] = carried("Reminders", empty.clone(), empty, request);
    assert_eq!(first, "reach New reminder, type ring the vet");
    assert_eq!(second, "press Add");

    let start = vec![control(1, Role::Button, "New event")];
    let form = vec![
        field(2, "Title", ""),
        field(3, "Time", ""),
        control(4, Role::Button, "Save"),
    ];
    let request = "create an event called Dentist at 15:00";
    let mut desk = Desk::new("Calendar", start);
    assert_eq!(desk.say(request), "press New event");
    desk.screen.elements = form;
    assert_eq!(
        desk.say(request),
        "reach Title, type Dentist, reach Time, type 15:00"
    );
    assert_eq!(desk.say(request), "press Save");
}

#[test]
fn a_letter_is_written_only_to_an_address_and_over_nothing() {
    let form = |to: &str| {
        vec![
            field(1, "To", to),
            field(2, "Subject", ""),
            field(3, "Message", ""),
            control(4, Role::Button, "Send"),
        ]
    };
    let say = |form: Vec<Element>, request: &str| Desk::new("Mail", form).say(request);
    assert_eq!(
        say(
            form(""),
            "send an email to ben@example.com saying see you at noon"
        ),
        "reach To, type ben@example.com, reach Message, type see you at noon"
    );
    assert!(idle(&say(form(""), "send an email to Ben saying hello")));
    let begun = say(
        form("anna@example.com"),
        "send an email to ben@example.com saying hello",
    );
    assert!(idle(&begun), "{begun}");
    // A draft is left where it is.
    let request = "start an email to carla@example.com, subject unsubscribe, don't send it yet";
    let [_, second] = carried("Mail", form(""), form("carla@example.com"), request);
    assert!(!second.contains("Send"), "{second}");
}

#[test]
fn a_line_is_added_at_the_end_of_a_note() {
    let list = || {
        vec![
            control(1, Role::Item, "shopping"),
            control(2, Role::Item, "ideas"),
        ]
    };
    let mut open = list();
    open.push(field(3, "Note text", "milk"));
    let [first, second] = carried("Notes", list(), open, "stick eggs on my shopping list");
    assert_eq!(first, "click shopping");
    assert_eq!(second, here("reach Note text, @end, type \neggs"));
}

#[test]
fn a_day_named_is_gone_to_first() {
    let day = |rows: &[&str]| {
        let mut all = vec![
            control(1, Role::Tab, "Today"),
            control(2, Role::Tab, "Tomorrow"),
        ];
        all.extend(
            (3..)
                .zip(rows)
                .map(|(id, name)| control(id, Role::Item, name)),
        );
        all
    };
    let request = "open up the gym thing I've got tomorrow";
    let [first, second] = carried(
        "Calendar",
        day(&["Standup 09:00"]),
        day(&["Dentist 14:30", "Gym 18:00"]),
        request,
    );
    assert_eq!(first, "press Tomorrow");
    assert_eq!(second, "click Gym 18:00");
}

#[test]
fn a_state_said_once_is_meant_for_both() {
    let switch = |id, name| Element {
        on: Some(false),
        ..control(id, Role::Check, name)
    };
    let list = vec![
        switch(1, "Dark mode"),
        switch(2, "Wi-Fi"),
        switch(3, "Bluetooth"),
    ];
    Desk::new("Settings", list).check(&[
        ("wifi on", "press Wi-Fi"),
        (
            "dark mode on, and the bluetooth too",
            "press Dark mode / press Bluetooth",
        ),
        ("make sure the wifi's on would you", "press Wi-Fi"),
        ("wifi on and bluetooth on", "press Wi-Fi / press Bluetooth"),
        ("hold on, I'm thinking", "-"),
        ("kill the blue tooth", "say"),
    ]);
}

#[test]
fn a_window_already_open_is_brought_forward_for_what_lives_there() {
    let mut desk = Desk::new("Safari", Vec::new());
    desk.screen.windows.push(window(2, "Notes", "Notes"));
    assert_eq!(desk.say("show me my shopping note"), "focus 2");
}

#[test]
fn text_to_be_typed_is_not_cut_at_a_deed() {
    Desk::new("TextEdit", Vec::new()).check(&[
        ("type salt and share it out", "type salt and share it out"),
        (
            "type apples and archive boxes",
            "type apples and archive boxes",
        ),
    ]);
}
