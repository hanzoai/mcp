//! The application a request implies without naming it, and a short request
//! that points back at the one before.

use super::desk::{buttons, control, Desk};
use super::*;

const APPS: &[&str] = &[
    "Calendar",
    "Finder",
    "Mail",
    "Messages",
    "Music",
    "Notes",
    "Reminders",
    "Safari",
];

fn front(app: &str, elements: Vec<Element>) -> Desk {
    Desk::new(app, elements).only(APPS)
}

/// Whether a line leaves for the web or brings up a browser.
fn web(got: &str) -> bool {
    got.starts_with("open http") || got == "open safari"
}

/// Whether a line presses the keys that go to a browser's address bar.
fn address(got: &str) -> bool {
    got.contains("keys ctrl+l") || got.contains("keys cmd+l")
}

#[test]
fn a_request_that_implies_an_application_opens_it() {
    front("Finder", Vec::new()).check(&[
        (
            "Find the latest email about the staging server and draft a reply to it.",
            "open mail",
        ),
        (
            "Add a reminder to call the plumber about the kitchen tap.",
            "open reminders",
        ),
        (
            "Open the calendar event for the standup on Monday.",
            "open calendar",
        ),
        (
            "Open the note where I keep the wifi passwords.",
            "open notes",
        ),
        (
            "Search my messages for the tracking number from the order.",
            "open messages",
        ),
        ("find the file called draft", "open finder"),
        ("Open the song called midnight city.", "open music"),
    ]);
}

#[test]
fn a_request_that_implies_none_opens_none() {
    let mut desk = front("studio", buttons(&["Search"]));
    for request in [
        "press 7",
        "scroll down",
        "what is on this page?",
        "click the search button",
        "open the third search result",
    ] {
        desk.fresh();
        let got = desk.say(request);
        assert!(!got.starts_with("open "), "{request:?}: {got}");
    }
}

#[test]
fn a_search_with_a_site_in_it_goes_to_the_web() {
    let mut desk = front("studio", Vec::new());
    for request in [
        "Search the web for pizza",
        "Look up the recipe for sourdough on the web and save it to a new note.",
        "Find the python packaging guide on read the docs.",
    ] {
        desk.fresh();
        let got = desk.say(request);
        assert!(
            web(got.split(" / ").next().unwrap_or_default()),
            "{request:?}: {got}"
        );
    }
    for request in [
        "Open the weather",
        "find the latest email about the staging server",
    ] {
        desk.fresh();
        let got = desk.say(request);
        assert!(!got.starts_with("open http"), "{request:?}: {got}");
    }
}

/// What the second request comes to after the first.
fn after(desk: &mut Desk, first: &str, then: &str) -> String {
    desk.fresh();
    desk.say(first);
    desk.say(then)
}

#[test]
fn a_request_that_points_back_is_known() {
    let mut desk = front("Safari", buttons(&["Star", "Reply", "Issues"]));
    for (then, expected) in [
        ("Give it a star.", "press Star"),
        ("Reply to that one saying I'll cover it.", "press Reply"),
        ("Open that one in a separate window.", "press Issues"),
    ] {
        assert_eq!(after(&mut desk, "click Issues", then), expected, "{then}");
    }
    assert_eq!(
        after(&mut desk, "click Star", "Open the issues tab."),
        "press Issues"
    );
}

#[test]
fn a_follow_up_presses_the_control_it_names() {
    let mut desk = front(
        "Safari",
        vec![
            control(1, Role::Menu, "Safari"),
            control(2, Role::Button, "Star"),
        ],
    );
    let got = after(
        &mut desk,
        "Open the pull request that adds dark mode.",
        "Give it a star.",
    );
    assert_eq!(got, "press Star");
}

#[test]
fn it_is_done_by_the_words_beside_it() {
    let mut desk = front("Calendar", buttons(&["Tomorrow", "Delete"]));
    assert_eq!(
        desk.say("I'm not going to the gym tomorrow, delete it"),
        "press Delete"
    );
    let mut desk = front("Calendar", buttons(&["Tomorrow"]));
    let got = desk.say("I'm not going to the gym tomorrow, delete it");
    assert!(!got.starts_with("press"), "{got}");
}

#[test]
fn a_follow_up_takes_the_thing_from_the_request_before() {
    let note = control(1, Role::Text, "Interview questions");
    let got = after(
        &mut front("Notes", vec![note]),
        "Open the note called interview questions.",
        "Open that one in a separate window.",
    );
    assert_eq!(got, "press Interview questions");
}

#[test]
fn a_follow_up_brings_back_the_application_before() {
    let compose = control(1, Role::Button, "Compose");
    let got = after(
        &mut front("Finder", vec![compose]),
        "Open the calendar app.",
        "Give it a star.",
    );
    assert_eq!(got, "open calendar");
}

#[test]
fn an_implied_application_is_opened_from_another() {
    front("Finder", Vec::new()).check(&[(
        "Find the latest email about the staging server and draft a reply to it.",
        "open mail",
    )]);
}

#[test]
fn a_search_on_a_site_brings_up_the_browser() {
    let got = front("studio", Vec::new()).say("Find the python packaging guide on read the docs.");
    assert!(web(&got), "{got}");
}

#[test]
fn a_search_in_a_browser_goes_to_its_search_field() {
    let field = control(1, Role::Field, "Smart Search Field");
    let got = front("Safari", vec![field]).say("Find the python packaging guide on read the docs.");
    assert!(
        got.starts_with("press Smart Search Field")
            || got.starts_with("reach Smart Search Field")
            || got.starts_with("open http"),
        "{got}"
    );
}

#[test]
fn a_search_in_a_browser_with_no_field_uses_the_address_bar() {
    let got = front("Safari", Vec::new()).say("Find the python packaging guide on read the docs.");
    assert!(address(&got) || got.starts_with("open http"), "{got}");
}

fn context_of(then: &str, previous: &str, app: &str, names: &[(Role, &str)]) -> String {
    let elements = (1..)
        .zip(names)
        .map(|(id, (role, name))| control(id, *role, name))
        .collect();
    after(&mut front(app, elements), previous, then)
}

#[test]
fn that_one_is_the_thing_asked_about_before() {
    let got = context_of(
        "Change that one to next Tuesday.",
        "Open the reminder for the roof inspection.",
        "Reminders",
        &[(Role::Text, "Oil change"), (Role::Text, "Roof inspection")],
    );
    assert_eq!(got, "press Roof inspection");
}

#[test]
fn that_one_is_not_the_applications_heading() {
    let got = context_of(
        "Change that one to next Tuesday.",
        "Open the reminder for the roof inspection.",
        "Reminders",
        &[
            (Role::Text, "Reminders"),
            (Role::Text, "Oil change"),
            (Role::Text, "Roof inspection"),
        ],
    );
    assert_eq!(got, "press Roof inspection");
}

#[test]
fn a_control_that_does_the_verb_comes_before_the_thing_asked_about() {
    let got = context_of(
        "Reply that I can make Friday.",
        "Find the message from the dentist about Friday.",
        "Messages",
        &[
            (Role::Text, "Dentist: checking in about Friday"),
            (Role::Button, "Reply"),
        ],
    );
    assert_eq!(got, "press Reply");
}

#[test]
fn a_control_named_in_the_follow_up_comes_first() {
    let got = context_of(
        "Give it a scar.",
        "Open the pull requests tab.",
        "Safari",
        &[(Role::Text, "Pull requests"), (Role::Button, "Star")],
    );
    assert_eq!(got, "press Star");
}

#[test]
fn a_follow_up_is_decided_without_a_model() {
    let got = context_of(
        "Give it a star.",
        "Open the pull request that adds dark mode.",
        "Safari",
        &[(Role::Menu, "Safari"), (Role::Button, "Star")],
    );
    assert_eq!(got, "press Star");
}

#[test]
fn an_implied_application_is_opened_without_a_model() {
    let downloads = control(1, Role::Text, "Downloads");
    front("Finder", vec![downloads])
        .check(&[("Add a reminder to call the plumber.", "open reminders")]);
}

#[test]
fn reminders_and_meetings_imply_their_application() {
    front("studio", Vec::new()).check(&[
        (
            "Remind me to water the plants every Sunday evening.",
            "open reminders",
        ),
        (
            "Put renewing the passport in my reminders for next month.",
            "open reminders",
        ),
        // "it" is found once the calendar shows: nothing here says what it is.
        (
            "Find my meeting with Dana tomorrow and open it.",
            "open calendar / model",
        ),
    ]);
}

/// A browser's page: the address bar, the page's search field and three links.
fn page() -> Desk {
    front(
        "Safari",
        vec![
            control(1, Role::Field, "Search Google or enter address"),
            control(2, Role::Field, "Search the web"),
            control(3, Role::Link, "News"),
            control(4, Role::Link, "Weather"),
            control(5, Role::Link, "Maps"),
        ],
    )
}

#[test]
fn an_application_already_in_front_is_not_opened_for_its_own_page() {
    let got = page().say("Open the weather forecast in Safari");
    assert!(!got.starts_with("open http") && !address(&got), "{got}");
}

#[test]
fn a_word_found_on_the_page_is_found_in_the_page() {
    page().check(&[("find the word weather on this page", "@find, type weather")]);
}

#[test]
fn a_file_request_in_the_file_manager_stays_there() {
    let report = control(1, Role::Text, "Q3 report");
    let got = front("Finder", vec![report])
        .say("find the quarterly report and copy it into a folder on the desktop");
    assert!(!got.contains("open ") && !address(&got), "{got}");
}

#[test]
fn what_the_page_shows_is_not_searched_for_on_the_web() {
    let got = page().say("Search the web for weather");
    assert!(!got.starts_with("open http"), "{got}");
}

#[test]
fn a_web_search_in_the_browser_is_run() {
    let got = page().say("Search the web for pizza");
    assert!(
        got.starts_with("open https://") && got.contains("pizza"),
        "{got}"
    );
}

#[test]
fn looking_something_up_on_the_web_is_a_web_search() {
    let field = control(1, Role::Field, "Search the web");
    let got = front("Safari", vec![field]).say("look up the recipe for sourdough on the web");
    assert!(
        got.starts_with("open https://") && got.contains("sourdough"),
        "{got}"
    );
}

#[test]
fn finding_the_word_is_finding_in_the_page() {
    page().check(&[("find the word weather", "@find, type weather")]);
}

#[test]
fn a_front_application_that_is_no_browser_gets_no_browser_keys() {
    for (app, request, item) in [
        (
            "Notes",
            "Open the note where I keep the wifi passwords",
            "wifi passwords",
        ),
        (
            "Mail",
            "Find the latest email about the staging server",
            "staging server",
        ),
        ("Finder", "find the file called draft", "draft"),
    ] {
        let got = front(app, vec![control(1, Role::Text, item)]).say(request);
        assert!(!got.contains("open ") && !address(&got), "{app}: {got}");
    }
}

#[test]
fn a_sites_name_inside_a_label_is_not_the_thing_asked_for() {
    let link = control(1, Role::Link, "Redirect");
    let got = front("Safari", vec![link]).say("find the python packaging guide on red the docs");
    assert!(!got.contains("press Redirect"), "{got}");
}

#[test]
fn this_page_is_the_page_in_front() {
    let mut desk = front("Safari", Vec::new());
    desk.check(&[
        ("find the word python on this page", "@find, type python"),
        ("highlight this page's title", "-"),
        ("find the word python on the web", "@find, type python"),
    ]);
    desk.fresh();
    let got = desk.say("find the python packaging guide on the web");
    assert!(web(&got), "{got}");
}

#[test]
fn an_implied_application_opens_from_across_applications() {
    let got = front("Finder", Vec::new()).say("Search the web for pizza");
    assert!(web(&got), "{got}");
    let number = control(1, Role::Text, "tracking number");
    front("Notes", vec![number]).check(&[(
        "Search my messages for the tracking number",
        "open messages",
    )]);
    let mut desk = page();
    desk.check(&[(
        "Open the weather forecast in Notes",
        "open notes / press Weather",
    )]);
}

#[test]
fn a_search_with_nothing_like_it_on_the_page_is_a_web_search() {
    let got = page().say("search the web for sourdough bread");
    assert!(
        got.starts_with("open https://") && got.contains("sourdough"),
        "{got}"
    );
}

#[test]
fn a_star_heard_as_a_scar_is_a_star() {
    let got = context_of(
        "Give it a scar.",
        "Open the pull request that adds dark mode.",
        "Safari",
        &[
            (Role::Button, "Star"),
            (Role::Link, "Pull requests"),
            (Role::Text, "Horizon"),
        ],
    );
    assert_eq!(got, "press Star");
}

#[test]
fn a_name_heard_nearly_is_that_control() {
    let mut desk = front(
        "studio",
        buttons(&["Star", "Start", "Rename", "Stop", "Cot"]),
    );
    desk.check(&[
        ("click scar", "press Star"),
        ("click sart", "press Start"),
        ("click satrt", "press Start"),
        ("click renaim", "press Rename"),
        ("click cat", "-"),
    ]);
}

#[test]
fn a_misheard_verb_still_presses_its_button() {
    let got = context_of(
        "Sart it.",
        "Open the timer for the pasta.",
        "Safari",
        &[
            (Role::Field, "Search Google or enter address"),
            (Role::Button, "Start"),
        ],
    );
    assert_eq!(got, "press Start");
}

#[test]
fn a_verb_two_letters_off_still_presses_its_button() {
    let got = context_of(
        "Renaim it.",
        "Open the file called draft.",
        "Finder",
        &[
            (Role::Field, "Search Google or enter address"),
            (Role::Button, "Rename"),
        ],
    );
    assert_eq!(got, "press Rename");
}

#[test]
fn a_follow_up_nothing_matches_gets_a_question_that_names_it() {
    let mut desk = front(
        "Safari",
        vec![
            control(1, Role::Button, "Star"),
            control(2, Role::Field, "Search Google or enter address"),
        ],
    );
    let _model = desk.model(serde_json::json!({"id": "none"}));
    desk.say("Open the reminder I set for the dentist.");
    let got = desk.think("Share that one with Dana.");
    assert!(
        (got.starts_with("say ") || got.starts_with("ask ")) && got.contains("Share that one"),
        "{got}"
    );
}

#[test]
fn a_weak_file_word_yields_to_the_screen_in_front() {
    let receipts = vec![
        control(1, Role::Item, "Receipt 1"),
        control(2, Role::Button, "Copy"),
    ];
    let request = "Copy the newest receipts into a folder";
    let got = front("Receipts", receipts).say(request);
    assert!(!got.contains("open finder"), "{got}");
    front("Receipts", vec![control(2, Role::Button, "Copy")]).check(&[
        ("Copy the newest invoices into a folder", "open finder"),
        ("Open the receipts folder in Finder", "open finder"),
    ]);
}

/// A shop with two things, each with its own button.
fn shop() -> Vec<Element> {
    vec![
        control(8, Role::Text, "Red sneakers"),
        control(9, Role::Button, "Add to Cart"),
        control(16, Role::Text, "Blue sandals"),
        control(17, Role::Button, "Add to Cart"),
    ]
}

#[test]
fn a_request_of_its_own_is_not_a_follow_up() {
    let mut elements = shop();
    for (id, name) in (30..).zip([
        "Appearance",
        "Note",
        "Total invoice",
        "Reply",
        "Dark mode",
        "Invoice",
    ]) {
        elements.push(control(id, Role::Button, name));
    }
    let mut desk = front("Safari", elements);
    for request in [
        "Click Add to Cart",
        "Add the blue sandals to the cart",
        "Go to Appearance and choose Dark",
        "Create a note that says pick it up",
        "What is the total on this invoice?",
        "Reply to the email from Priya and say I'll do it",
        "Open the pull request that adds dark mode",
        "Open the invoice and forward it",
    ] {
        let got = after(&mut desk, "Open the red sneakers", request);
        assert!(!got.contains("press Red sneakers"), "{request:?}: {got}");
    }
}

#[test]
fn requests_that_point_back_do_what_they_say() {
    let mut desk = front("Safari", buttons(&["Star", "Reply", "Share", "Issues"]));
    for (request, expected) in [
        ("Star it", "press Star"),
        ("Star that", "press Star"),
        ("Star this", "press Star"),
        ("Open that one", "press Issues"),
        ("Reply to that email", "press Reply"),
        ("Share this with Sam", "press Share"),
    ] {
        assert_eq!(
            after(&mut desk, "click Issues", request),
            expected,
            "{request}"
        );
    }
}

#[test]
fn the_request_before_says_which_row() {
    let mut desk = front("Safari", shop());
    desk.say("Show the blue sandals");
    let thought = desk
        .brain
        .think("Add it to the cart", &desk.screen, &mut desk.look)
        .expect("thought");
    assert!(
        matches!(&thought, Thought::Act(plan) if plan.acts == [Act::Press { element: 17 }]),
        "{thought:?}"
    );
}

#[test]
fn a_question_or_this_page_is_not_a_follow_up() {
    let chat = || {
        vec![
            control(1, Role::Button, "Chat with assistant"),
            control(2, Role::Link, "Issues"),
        ]
    };
    let mut desk = front("Safari", chat());
    for previous in ["go to Safari", "open the issues"] {
        for request in [
            "what this page is about?",
            "What is this page about?",
            "what is on this page?",
            "what is this?",
            "what's it for?",
            "and what does that do?",
            "who made it?",
            "how does this work?",
            "is it free?",
            "can you explain this?",
            "tell me about it",
            "summarize it",
            "close this tab",
            "print this page",
        ] {
            let got = after(&mut desk, previous, request);
            assert!(!got.contains("press "), "{request:?}: {got}");
        }
    }
}

#[test]
fn a_question_word_is_not_a_misheard_button() {
    let got = context_of(
        "what about that one?",
        "open the issues",
        "Safari",
        &[
            (Role::Button, "Chat with assistant"),
            (Role::Link, "Issues"),
        ],
    );
    assert_eq!(got, "press Issues");
}

#[test]
fn a_request_put_as_a_question_still_points_back() {
    let mut desk = front("Safari", buttons(&["Star", "Issues"]));
    for (request, expected) in [
        ("can you star it?", "press Star"),
        ("do that one", "press Issues"),
        ("open this", "press Issues"),
        ("how about this one?", "press Issues"),
    ] {
        assert_eq!(
            after(&mut desk, "click Issues", request),
            expected,
            "{request}"
        );
    }
}

#[test]
fn a_follow_up_asks_when_nothing_says_which() {
    let mut desk = front("Safari", shop());
    desk.say("Go back");
    let got = desk.think("Add it to the cart");
    assert!(got.starts_with("ask "), "{got}");
}

#[test]
fn a_follow_up_with_a_second_part_goes_on() {
    let mut desk = front("Safari", buttons(&["Star", "Issues"]));
    let got = after(
        &mut desk,
        "Open the repository",
        "Give it a star and open the issues",
    );
    assert_eq!(got, "press Star / press Issues");
    let got = after(&mut desk, "Open the repository", "Give it a star");
    assert_eq!(got, "press Star");
}
