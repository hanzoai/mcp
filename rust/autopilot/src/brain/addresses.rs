//! Web addresses said or typed, and commands that repeat.

use super::desk::*;

/// What a request comes to, where every row must hold these pieces.
fn holding(rows: &[(&str, &[&str])]) {
    let mut desk = Desk::new("Finder", Vec::new());
    let mut wrong = Vec::new();
    for (request, pieces) in rows {
        desk.fresh();
        let got = desk.say(request);
        if !pieces.iter().all(|p| got.contains(p)) {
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
fn a_search_on_a_site_opens_its_results() {
    holding(&[(
        "search for attention on arxiv",
        &["open https://", "arxiv.org", "attention"],
    )]);
}

#[test]
fn an_address_opens_in_the_browser_it_is_asked_for_in() {
    holding(&[
        ("open github.com in Firefox", &["firefox", "github.com"]),
        (
            "search for cats on youtube in Firefox.",
            &["firefox", "youtube.com", "cats"],
        ),
        (
            "open github.com using google chrome",
            &["chrome", "github.com"],
        ),
        ("open github.com", &["open https://github.com"]),
    ]);
}

#[test]
fn a_verb_that_lost_its_space_is_not_part_of_the_address() {
    holding(&[
        ("Openamazon.com", &["open https://amazon.com"]),
        ("openamazon dot com.", &["open https://amazon.com"]),
        ("Openamazon.de", &["open https://amazon.de"]),
        ("Visitgithub.com", &["open https://github.com"]),
        ("Openmail.google.com", &["open https://mail.google.com"]),
        ("Openwww.example.com", &["open https://www.example.com"]),
        (
            "Openamazon.com/cart in Safari",
            &["safari", "open https://amazon.com/cart"],
        ),
        (
            "Openamazon.com and scroll down",
            &["open https://amazon.com", "scroll"],
        ),
    ]);
}

#[test]
fn an_address_that_starts_with_that_word_is_left_alone() {
    holding(&[
        ("openai.com", &["open https://openai.com"]),
        ("Open openai.com", &["open https://openai.com"]),
        ("opentable.com", &["open https://opentable.com"]),
        ("open.spotify.com", &["open https://open.spotify.com"]),
        ("Open openfoobar.com", &["open https://openfoobar.com"]),
        ("https://openfoobar.com", &["open https://openfoobar.com"]),
        ("Open amazon.com", &["open https://amazon.com"]),
    ]);
}

#[test]
fn an_address_that_could_be_either_is_not_opened() {
    let mut desk = Desk::new("Finder", Vec::new());
    desk.check(&[
        ("Openfoobar.com", "-"),
        ("Openfoobar dot com.", "-"),
        ("Visitlondon.com", "-"),
    ]);
}

#[test]
fn a_word_heard_wrong_for_an_application_still_opens_it() {
    Desk::new("Finder", Vec::new()).check(&[("open male", "open mail")]);
}

#[test]
fn more_repeats_the_last_scroll() {
    let mut desk = Desk::new("Finder", Vec::new());
    let first = desk.say("scroll down");
    assert_eq!(desk.say("more"), first);
    desk.fresh();
    assert!(idle(&desk.say("more")));
}
