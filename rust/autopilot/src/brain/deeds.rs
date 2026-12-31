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

/// Items with these names, numbered from one.
fn rows(names: &[&str]) -> Vec<Element> {
    (1..)
        .zip(names)
        .map(|(id, name)| control(id, Role::Item, name))
        .collect()
}

#[test]
fn the_kind_said_last_says_where_a_thing_is_kept() {
    for (said, cue) in [
        ("the calendar themes note", "w.in_notes"),
        ("the note about the meeting", "w.in_notes"),
        ("the email about the meeting", "w.in_mail"),
        ("look for the email about files", "w.in_mail"),
        ("remind me about the meeting", "w.in_reminders"),
        ("my notes for the meeting", "w.in_notes"),
        ("the meeting called old notes", "w.in_calendar"),
        ("Drew Post from my contacts", "w.in_contacts"),
        ("le courriel sur la réunion", "w.in_mail"),
        ("la nota sobre la reunión", "w.in_notes"),
        ("关于会议的笔记", "w.in_notes"),
    ] {
        let found = refer::home(&lang::plain(said)).map(|(cue, _)| cue);
        assert_eq!(found, Some(cue), "{said}");
    }
    assert!(refer::home("the thing over there").is_none());
}

#[test]
fn what_is_not_here_is_gone_to() {
    let mut desk = Desk::new("Safari", Vec::new());
    desk.install(&["Contacts", "Reminders"]);
    desk.check(&[
        ("open the calendar themes note", "open notes"),
        ("archive the one about calendar changes", "open mail"),
        ("pull up the message from Will", "open mail"),
        ("open Omar's card", "open contacts"),
        ("what's Grace's number", "open contacts"),
        ("call the bank is done", "open reminders"),
        ("delete the yoga tomorrow", "open calendar"),
        ("what time's the dentist tomorrow?", "open calendar"),
        ("what did I put on the shopping note", "open notes"),
    ]);
    // Messages of an application no rule knows are its own.
    Desk::new("Slack", Vec::new()).check(&[("delete Hannah's message", "-")]);
}

#[test]
fn a_message_is_not_looked_for_among_people() {
    let people = rows(&["Nora Quinn", "Omar Siddiqui"]);
    Desk::new("Contacts", people).check(&[
        ("pull up the message from Nora", "open mail"),
        ("open Nora's card", "click Nora Quinn"),
    ]);
}

#[test]
fn what_was_given_up_is_what_it_means() {
    let mut day = vec![
        control(1, Role::Tab, "Today"),
        control(2, Role::Tab, "Tomorrow"),
    ];
    let said = "I can't make the yoga tomorrow, delete it";
    let mut desk = Desk::new("Calendar", day.clone());
    assert_eq!(
        desk.say(said),
        "press Tomorrow; then delete the yoga tomorrow"
    );
    day.push(control(3, Role::Item, "Yoga 18:00"));
    desk.screen.elements = day;
    assert_eq!(desk.say("delete the yoga tomorrow"), "click Yoga 18:00");
}

#[test]
fn a_chore_that_reads_like_an_order_is_done() {
    let list = vec![
        control(1, Role::Check, "Call the bank"),
        control(2, Role::Check, "Write to Omar"),
    ];
    Desk::new("Reminders", list).check(&[
        ("call the bank is done", "press Call the bank"),
        ("write to Omar is done", "press Write to Omar"),
        ("I'm done with call the bank", "press Call the bank"),
        ("the build is done", "-"),
    ]);
}

#[test]
fn a_question_is_answered_from_what_it_opens() {
    let people = rows(&["Grace Kim", "Hannah Stein"]);
    let card = vec![
        control(1, Role::Text, "Grace Kim"),
        field(2, "Phone", "555 0178"),
        field(3, "Email", "grace@example.com"),
    ];
    let ask = "what's Grace's number again?";
    let [first, second] = carried("Contacts", people.clone(), card.clone(), ask);
    assert_eq!(first, "click Grace Kim");
    assert_eq!(second, "say Grace: 555 0178");
    let [_, second] = carried("Contacts", people, card, "what is Grace's email address");
    assert_eq!(second, "say Grace: grace@example.com");

    let mut open = rows(&["shopping", "ideas"]);
    open.push(field(3, "Note text", "milk\neggs"));
    let ask = "what did I put on the shopping note";
    let [first, second] = carried("Notes", rows(&["shopping", "ideas"]), open, ask);
    assert_eq!(first, "click shopping");
    assert_eq!(second, "say milk, eggs");

    let days = |row: Option<&str>| {
        let mut all = vec![
            control(1, Role::Tab, "Today"),
            control(2, Role::Tab, "Tomorrow"),
        ];
        all.extend(row.map(|name| control(3, Role::Item, name)));
        all
    };
    let ask = "what time's the dentist tomorrow?";
    let [first, second] = carried("Calendar", days(None), days(Some("Dentist 14:30")), ask);
    assert_eq!(first, "press Tomorrow");
    assert_eq!(second, "say Dentist 14:30");
}

#[test]
fn a_person_is_added_with_a_number() {
    let request = "add a contact for Sam Hill with number 555 0199";
    let form = vec![
        field(1, "Name", ""),
        field(2, "Phone", ""),
        control(3, Role::Button, "Save"),
    ];
    let mut desk = Desk::new("Contacts", vec![control(1, Role::Button, "New contact")]);
    assert_eq!(desk.say(request), "press New contact");
    desk.screen.elements = form;
    assert_eq!(
        desk.say(request),
        "reach Name, type Sam Hill, reach Phone, type 555 0199"
    );
    assert_eq!(desk.say(request), "press Save");
}

#[test]
fn a_setting_is_told_by_its_last_word() {
    let radio = |id, name| Element {
        on: Some(false),
        ..control(id, Role::Radio, name)
    };
    let share = Element {
        on: Some(true),
        ..control(4, Role::Check, "Share analytics")
    };
    let page = vec![
        radio(1, "Small"),
        radio(2, "Medium"),
        radio(3, "Large"),
        share,
    ];
    let mut desk = Desk::new("Settings", page);
    desk.check(&[
        ("text size large please", "press Large"),
        ("set the text size to small", "press Small"),
        ("share analytics off please", "press Share analytics"),
    ]);
    // It is of nothing's settings that the page is opened.
    desk.fresh();
    let got = desk.say("open Settings");
    assert!(!got.contains("missing"), "{got}");
}

#[test]
fn what_follows_an_opened_note_goes_in_it() {
    let mut open = rows(&["gift list", "packing"]);
    open.push(field(3, "Note text", "scarf"));
    assert_eq!(
        Desk::new("Notes", open).say("open the gift list note and add olives"),
        here("click gift list / reach Note text, @end, type \nolives")
    );
}

#[test]
fn a_note_is_dictated_whole() {
    assert_eq!(
        split("new note: running ten minutes late"),
        ["new note", "type running ten minutes late"]
    );
    assert_eq!(
        split("make a note that says delete the old one and send me the new one"),
        [
            "make a note",
            "type delete the old one and send me the new one"
        ]
    );
}
