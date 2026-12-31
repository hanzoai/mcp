//! What is decided without a model: grammar, keys, sums, pointing, installed
//! applications.

use super::desk::{buttons, control, here, idle, screen, window, Desk};
use super::*;

/// A calculator's keys, its clear key named as given.
fn keypad(names: &[&str]) -> Desk {
    Desk::new("Calculator", buttons(names))
}

const KEYS: &[&str] = &[
    "All Clear",
    "7",
    "8",
    "9",
    "÷",
    "4",
    "5",
    "6",
    "×",
    "1",
    "2",
    "3",
    "-",
    "0",
    ".",
    "Equals",
    "Add",
];

/// The presses that type these keys.
fn presses(keys: &str) -> String {
    let presses: Vec<String> = keys
        .chars()
        .map(|c| match c {
            '+' => "press Add".into(),
            '=' => "press Equals".into(),
            c => format!("press {c}"),
        })
        .collect();
    presses.join(", ")
}

fn plain() -> Desk {
    Desk::new("studio", buttons(&["Save"]))
}

#[test]
fn a_scroll_needs_no_model_and_takes_an_amount() {
    plain().check(&[
        ("scroll down", "scroll -5"),
        ("scroll up", "scroll 5"),
        ("Scroll down by 3.", "scroll -3"),
    ]);
}

#[test]
fn keys_and_combinations_said_by_name_are_pressed() {
    plain().check(&[
        ("press 7", "keys 7"),
        ("hit cmd+shift+]", "keys cmd+shift+]"),
    ]);
}

#[test]
fn typed_text_keeps_its_case() {
    plain().check(&[("type Hello World", "type Hello World")]);
}

#[test]
fn finding_drops_on_this_page() {
    Desk::new("Safari", Vec::new()).check(&[
        ("find pizza on this page", "@find, type pizza"),
        ("find", "@find"),
    ]);
}

#[test]
fn browser_phrases_are_the_browsers_own_keys() {
    Desk::new("Safari", Vec::new()).check(&[
        ("zoom in", "@zoomin"),
        ("next tab", "@nexttab"),
        ("go back", "@back"),
        ("refresh the page", "@reload"),
        ("undo that", "@undo"),
        ("actual size", "@zoomreset"),
    ]);
}

#[test]
fn a_compound_request_is_every_part_in_order() {
    Desk::new("Safari", Vec::new()).check(&[
        ("scroll down and reload", "scroll -5 / @reload"),
        ("scroll down then press cmd+t", "scroll -5 / keys cmd+t"),
    ]);
}

#[test]
fn text_in_a_compound_request_keeps_its_case_and_beginning() {
    Desk::new("Safari", Vec::new()).check(&[
        (
            "scroll down and type Hello World",
            "scroll -5 / type Hello World",
        ),
        (
            "Scroll down then type Hello World.",
            "scroll -5 / type Hello World.",
        ),
        (
            "go back and undo and type Hello",
            "@back / @undo / type Hello",
        ),
        (
            "go back and undo and undo and type A",
            "@back / @undo / @undo / type A",
        ),
    ]);
}

#[test]
fn a_site_is_opened_after_another_command() {
    plain().check(&[(
        "scroll down and open amazon.com",
        "scroll -5 / open https://amazon.com",
    )]);
}

#[test]
fn a_part_no_rule_covers_goes_to_a_model() {
    plain().check(&[("scroll down and do the dishes", "model")]);
}

#[test]
fn an_app_to_open_leaves_the_rest_of_the_request_whole() {
    assert_eq!(
        split("open calculator and add 2 and 2"),
        ["open calculator", "add 2 and 2"]
    );
    let mut desk = keypad(KEYS);
    for request in ["Add 2 and 2.", "add 2 and 2"] {
        assert_eq!(desk.say(request), presses("2+2="), "{request}");
    }
}

#[test]
fn a_sum_presses_a_keypad_by_the_names_it_gives_its_keys() {
    keypad(KEYS).check(&[("add 7 and 4", &presses("7+4="))]);
    let without: Vec<&str> = KEYS.iter().copied().filter(|k| *k != "Equals").collect();
    keypad(&without).check(&[("add 7 and 4", "-")]);
}

#[test]
fn an_unfinished_number_is_cleared_before_adding() {
    let unfinished: Vec<&str> = KEYS
        .iter()
        .map(|k| if *k == "All Clear" { "Clear" } else { *k })
        .collect();
    keypad(&unfinished).check(&[("add 7 and 4", &format!("press Clear, {}", presses("7+4=")))]);
    keypad(KEYS).check(&[("add 7 and 4", &presses("7+4="))]);
}

#[test]
fn numbers_to_add_can_be_words() {
    let rows: Vec<(&str, String)> = [
        ("Add seven and four.", "7+4="),
        ("add 7 and four", "7+4="),
        ("add twenty-one and thirty five", "21+35="),
        ("add ten and zero", "10+0="),
        ("add a hundred and five and six", "105+6="),
        ("add two and one hundred and five", "2+105="),
        ("add one hundred and five", "100+5="),
        (
            "add two thousand three hundred and a thousand",
            "2300+1000=",
        ),
    ]
    .iter()
    .map(|(said, keys)| (*said, presses(keys)))
    .collect();
    let rows: Vec<(&str, &str)> = rows.iter().map(|(a, b)| (*a, b.as_str())).collect();
    keypad(KEYS).check(&rows);
}

#[test]
fn what_is_not_a_sum_is_left_to_a_model() {
    keypad(KEYS).check(&[
        ("add seven", "-"),
        ("add seven and", "-"),
        ("add seven and milk", "-"),
        ("add twenty eleven and four", "-"),
        ("add a and four", "-"),
        ("add hundred and four", "-"),
        ("add seven four and two", "-"),
        // Three numbers said are three numbers added.
        ("add one and two and three", &presses("1+2+3=")),
    ]);
}

#[test]
fn a_question_and_silence_do_nothing() {
    let mut desk = plain();
    for request in ["what is on this page?", ""] {
        let got = desk.say(request);
        assert!(got.is_empty() || idle(&got), "{request:?}: {got:?}");
    }
}

#[test]
fn show_me_the_thing_opens_no_application() {
    plain().check(&[
        ("show me the apple menu", "-"),
        ("show the apple menu", "-"),
        ("show me a map", "open maps"),
        ("show safari", "open safari"),
    ]);
}

#[test]
fn clipboard_and_repeat_phrases() {
    let mut desk = plain();
    desk.check(&[
        ("copy", "@copy"),
        ("paste that", "@paste"),
        ("select all", "@selectall"),
    ]);
    desk.fresh();
    assert_eq!(desk.say("scroll down"), "scroll -5");
    assert_eq!(desk.say("more"), "scroll -5");
    let far = desk.say("scroll down a lot");
    let lines: i32 = far
        .strip_prefix("scroll ")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("\"scroll down a lot\" gave {far:?}"));
    assert!(lines < -5, "a lot is further than once, got {far}");
}

#[test]
fn pointing_and_highlighting_do_not_click() {
    Desk::new("studio", buttons(&["Save"])).check(&[
        ("point at Save", "point Save"),
        ("highlight the invoice total", "-"),
    ]);
}

#[test]
fn french_asks_to_be_shown() {
    let names = [
        "Panier",
        "Liste",
        "Favoris",
        "Commandes",
        "Recherche",
        "Facture",
    ];
    Desk::new("Safari", buttons(&names)).check(&[
        ("Montre-moi mon panier", "point Panier"),
        ("Montrez-moi ma liste", "point Liste"),
        ("Montre moi mes favoris", "point Favoris"),
        ("Montrez moi les commandes", "point Commandes"),
        ("Montre-moi le bouton Recherche", "point Recherche"),
        ("Montre-moi la facture.", "point Facture"),
        ("Montre-moi mon panier, s’il te plaît.", "point Panier"),
        ("Montre-moi le panier ?", "point Panier"),
    ]);
}

#[test]
fn a_french_request_that_goes_on_is_not_only_pointing() {
    let mut desk = Desk::new("Safari", buttons(&["Panier", "Payer", "Acheter", "Buy"]));
    desk.check(&[
        ("Ne me montre pas mon panier", "-"),
        ("Montre-moi comment payer", "-"),
        (
            "Montre-moi le panier et clique sur Acheter",
            "point Panier / press Acheter",
        ),
        (
            "Montre-moi le panier. Clique sur Acheter.",
            "point Panier / press Acheter",
        ),
        (
            "Montre-moi le panier, clique sur Acheter",
            "point Panier / press Acheter",
        ),
        (
            "Montre-moi le panier and click Buy",
            "point Panier / press Buy",
        ),
        ("Montre-moi le calendrier", "open calendar"),
        ("Montre-moi mes notes", "open notes"),
    ]);
    desk.fresh();
    let got = desk.say("Montre-moi mon panier puis valide");
    assert!(got.starts_with("point Panier / "), "{got}");
}

#[test]
fn a_kind_word_is_not_part_of_the_name() {
    let mut desk = Desk::new("studio", buttons(&["Plugins", "Recents", "Share"]));
    desk.check(&[
        ("show me the Plugins button", "point Plugins"),
        ("show me the Recents tab", "point Recents"),
        ("show me the button", "-"),
        ("where is the plugins button", "point Plugins"),
    ]);
    // A label that has the word keeps the exact match.
    desk.screen
        .elements
        .push(control(4, Role::Button, "Share button"));
    desk.check(&[("show me the Share button", "point Share button")]);
}

#[test]
fn only_a_request_to_be_shown_where_just_points() {
    Desk::new("Notes", buttons(&["Recents", "Save", "Note"])).check(&[
        ("where is Recents", "point Recents"),
        ("point at Save", "point Save"),
        ("how do I make a note", "-"),
        ("click Recents", "press Recents"),
        ("make me a note", "-"),
    ]);
}

#[test]
fn a_where_request_that_goes_on_is_carried_on() {
    let names = [
        "Share",
        "Save",
        "Sidebar",
        "Find and Replace",
        "Privacy and Security",
    ];
    let mut desk = Desk::new("studio", buttons(&names));
    for (request, at, expected) in [
        (
            "where is Share and click it",
            0,
            "point Share / press Share",
        ),
        ("point at Save and click it", 1, "point Save / press Save"),
    ] {
        desk.look.pointer = Some(desk.screen.elements[at].rect.center());
        desk.fresh();
        assert_eq!(desk.say(request), expected, "{request}");
    }
    desk.fresh();
    let got = desk.say("where is the sidebar, then close it");
    assert!(got.starts_with("point Sidebar / "), "{got}");
    desk.check(&[
        ("where is Find and Replace", "point Find and Replace"),
        (
            "where is Privacy and Security",
            "point Privacy and Security",
        ),
    ]);
}

#[test]
fn a_request_to_format_is_not_answered_by_pointing() {
    Desk::new("Notes", buttons(&["Highlight", "Underline", "Total"])).check(&[
        ("highlight the invoice total", "-"),
        ("underline the selected text", "-"),
        ("highlight the first row in yellow", "-"),
        ("highlight the title and make it bold", "-"),
    ]);
}

#[test]
fn without_its_kind_word_a_name_matches_exactly() {
    let has = |names: &[&str]| Desk::new("studio", buttons(names));
    has(&["Next"]).check(&[("where is the x button", "missing")]);
    has(&["Autosave"]).check(&[("where is the save icon", "missing")]);
    has(&["Save", "Autosave"]).check(&[("where is the save icon", "point Save")]);
    for position in ["next", "previous", "last", "new"] {
        let name = format!("{}{}", position[..1].to_uppercase(), &position[1..]);
        has(&[&name]).check(&[(&format!("where is the {position} tab"), "-")]);
    }
    has(&["Next"]).check(&[("where is the Next button", "point Next")]);
    has(&["Next", "Next page"]).check(&[("where is the next button", "point Next")]);
    has(&["Downloads"]).check(&[
        ("where is the Downloads tab", "point Downloads"),
        ("where is the downloads icon", "point Downloads"),
    ]);
}

#[test]
fn a_spoken_site_is_an_address() {
    let mut desk = plain();
    desk.check(&[("open github.com", "open https://github.com")]);
    let got = desk.say("search for cats on youtube");
    assert!(
        got.contains("youtube.com"),
        "a search on a named site goes to that site, got {got:?}"
    );
}

#[test]
fn a_chord_said_in_its_own_notation_is_that_chord() {
    plain().check(&[
        ("press cmd+=", "keys cmd+="),
        ("press cmd+shift+]", "keys cmd+shift+]"),
        ("press ctrl+enter", "keys ctrl+enter"),
    ]);
}

#[test]
fn modifiers_are_put_in_one_order() {
    plain().check(&[
        ("press cmd+shift+t", "keys cmd+shift+t"),
        ("press shift+cmd+t", "keys cmd+shift+t"),
    ]);
}

#[test]
fn a_key_has_one_name() {
    plain().check(&[
        ("press enter", "keys enter"),
        ("press return", "keys enter"),
        ("press backspace", "keys backspace"),
        ("press spacebar", "keys space"),
    ]);
}

#[test]
fn what_is_no_chord_presses_no_key() {
    plain().check(&[("press cmd", "-"), ("press foo+t", "-"), ("press", "-")]);
}

#[test]
fn an_application_bundle_is_found_by_its_name() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir_all(dir.path().join("Fake Calc.app/Contents")).expect("bundle");
    let mut index = apps::Apps::new(vec![dir.path().to_path_buf()]);
    let mut found = |said: &str| -> Vec<String> {
        let want = find::name(said, 0);
        index.find(&want).into_iter().map(|a| a.name).collect()
    };
    assert_eq!(found("fake calc"), ["Fake Calc"]);
    assert_eq!(found("no such app"), [""; 0]);
}

#[test]
fn an_article_names_no_application() {
    let dir = tempfile::tempdir().expect("dir");
    for name in ["The Unarchiver.app", "Anki.app"] {
        std::fs::create_dir_all(dir.path().join(name)).expect("bundle");
    }
    let mut index = apps::Apps::new(vec![dir.path().to_path_buf()]);
    let mut found = |said: &str| -> Vec<String> {
        let want = find::name(said, 0);
        index.find(&want).into_iter().map(|a| a.name).collect()
    };
    for word in ["the", "The", "a", "an", "my"] {
        assert_eq!(found(word), [""; 0], "{word}");
    }
    assert_eq!(found("the unarchiver"), ["The Unarchiver"]);
    assert_eq!(found("unarchiver"), ["The Unarchiver"]);
}

#[test]
fn a_helper_inside_another_application_is_not_one_to_open() {
    let dir = tempfile::tempdir().expect("dir");
    for bundle in [
        "Safari.app",
        "Status Tool.app",
        "Trackpad.appex",
        "Widgets.xpc",
        "Browser.app/Contents/Frameworks/Core.framework/Helpers/Browser Helper.app",
    ] {
        std::fs::create_dir_all(dir.path().join(bundle)).expect("bundle");
    }
    let mut index = apps::Apps::new(vec![dir.path().to_path_buf()]);
    let mut found = |said: &str| index.find(&find::name(said, 0)).len();
    for name in ["safari", "status tool", "browser"] {
        assert_eq!(found(name), 1, "{name}");
    }
    for name in ["trackpad", "widgets", "browser helper"] {
        assert_eq!(found(name), 0, "{name}");
    }
    // One shipped inside another is still opened by its name.
    // Only what is installed is opened.
    let mut desk = plain();
    desk.install(&["Simulator"]);
    desk.check(&[("open simulator", "open simulator")]);
}

#[test]
fn a_french_cart_is_pointed_at_wherever_it_is() {
    let names: Vec<String> = (1..=40).map(|i| format!("Produit {i}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut desk = Desk::new("Safari", buttons(&names));
    let request = "Montre-moi mon panier";
    for i in 0..40 {
        let old = std::mem::replace(&mut desk.screen.elements[i].name, "Panier".into());
        desk.fresh();
        assert_eq!(desk.say(request), "point Panier", "position {}", i + 1);
        desk.screen.elements[i].name = old;
    }
    desk.fresh();
    assert!(idle(&desk.say(request)), "no cart");
    desk.screen.elements[12].name = "Panier".into();
    desk.screen.elements[38].name = "Panier".into();
    desk.fresh();
    assert!(desk.say(request).starts_with("ask "), "two carts");
    desk.screen.elements[12].name = "Produit 13".into();
    desk.screen.elements[38].enabled = false;
    desk.fresh();
    let got = desk.say(request);
    assert!(idle(&got), "a cart that is greyed out: {got}");
}

#[test]
fn a_scroll_and_a_key_are_steps_as_said() {
    plain().check(&[("scroll up 2", "scroll 2"), ("press 7", "keys 7")]);
}

#[test]
fn an_application_with_nothing_to_reload_is_told_so() {
    Desk::new("TextEdit", Vec::new()).check(&[("reload", "say")]);
}

#[test]
fn typing_reaches_the_one_field_first() {
    let field = control(3, Role::Field, "Address");
    Desk::new("studio", vec![field]).check(&[("type pizza", "reach Address, type pizza")]);
}

#[test]
fn stop_does_nothing_on_screen() {
    let got = plain().say("stop");
    assert!(idle(&got), "{got}");
}

#[test]
fn quitting_an_application_by_name_opens_it_and_quits_it() {
    let mut desk = plain();
    desk.check(&[
        ("quit calculator", &here("open calculator; then @quit")),
        ("close window", "@closewindow"),
    ]);
    Desk::new("Safari", Vec::new())
        .check(&[("quit safari", "@quit"), ("close window", "@closewindow")]);
}

#[test]
fn a_bundle_id_in_front_is_that_application() {
    let mut screen = screen("com.apple.Safari", Vec::new());
    screen.windows = vec![window(1, "com.apple.Safari", "Start")];
    screen.window = screen.windows.first().cloned();
    Desk::of(screen).check(&[("quit safari", "@quit")]);
}

#[test]
fn deleting_a_page_is_not_closing_it_unasked() {
    Desk::new("Safari", Vec::new()).check(&[("close tab", "@closetab"), ("delete this page", "-")]);
}
