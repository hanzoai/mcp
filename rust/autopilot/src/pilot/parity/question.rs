//! When more than one thing fits, it asks, and the answer finishes the job.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const NAMES: [&str; 3] = [
    "Acme Steel Travel Mug",
    "Borealis Cups, Black",
    "Cirrus Camp Tumbler",
];

/// The buttons under the three products.
const ACME: u64 = 101;
const BOREALIS: u64 = 103;
const CIRRUS: u64 = 105;

/// Three products side by side, each with its own button of the same name.
fn shop(label: &str) -> Desk {
    let mut d = desk();
    d.windows = vec![window(1, "shop", true)];
    d.elements = vec![control(DISPLAY, Role::Text, "display", 200, 200)];
    for (i, name) in NAMES.iter().enumerate() {
        let (id, x) = (100 + 2 * i as u64, 20 + 120 * i as i32);
        d.elements.push(control(id, Role::Link, name, x, 50));
        d.elements.push(control(id + 1, Role::Button, label, x, 80));
    }
    d
}

/// Asks for one of the three and checks that it asks which.
fn ask(label: &str, request: &str) -> Rig {
    let r = rig(shop(label), Mode::Autopilot);
    let said = replies(&r.say(request));
    assert!(said.iter().any(|t| t.contains("Which one")), "{said:?}");
    assert!(r.sent().is_empty());
    r
}

#[test]
fn naming_the_item_presses_its_own_button() {
    for (answer, id) in [
        ("The Acme mug.", ACME),
        ("the black one", BOREALIS),
        ("Um, the one from Cirrus", CIRRUS),
    ] {
        let r = ask("Add to cart", "Click the Add to cart button");
        r.say(answer);
        assert_eq!(r.sent(), [press(id)], "\"{answer}\"");
    }
}

#[test]
fn the_rest_of_the_request_goes_on_after_the_answer() {
    let r = rig(shop("Add to cart"), Mode::Autopilot);
    r.say("click Add to cart then press Acme Steel Travel Mug");
    r.say("the Acme mug");
    assert_eq!(r.sent(), [press(ACME), press(ACME - 1)]);
}

#[test]
fn an_answer_that_fits_none_keeps_the_question_open() {
    let r = ask("Add to cart", "Click the Add to cart button");
    r.say("the yellow one");
    r.say("Yes.");
    assert!(r.sent().is_empty());
    r.say("the Cirrus tumbler");
    assert_eq!(r.sent(), [press(CIRRUS)]);
}

#[test]
fn after_no_a_name_said_later_is_no_answer() {
    let r = ask("Add to cart", "Click the Add to cart button");
    r.say("No");
    r.say("the Cirrus tumbler");
    assert!(r.sent().is_empty());
}

#[test]
fn a_choice_that_deletes_still_waits_for_a_yes() {
    let r = ask("Delete", "Click the Delete button");
    r.say("the Acme mug");
    assert_eq!(r.held().step.acts, [press(ACME)]);
    assert!(r.sent().is_empty());
}

/// Waits until the model has been given a choice to make.
fn deciding(stub: &Stub) {
    let end = std::time::Instant::now() + HUNG;
    while !lock(&stub.seen).iter().any(|r| r.line.starts_with("POST")) {
        assert!(std::time::Instant::now() < end, "no model was asked");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A model that keeps its choice of `id` until released.
fn held_model(id: &'static str) -> (Stub, Arc<AtomicBool>) {
    use crate::brain::stub;
    let release = Arc::new(AtomicBool::new(false));
    let released = release.clone();
    let stub = Stub::on("127.0.0.1", move |r| {
        if r.line.contains("/engine/status") {
            stub::ok(serde_json::json!({"active_models": [{"id": "zen7", "loaded": true}]}))
        } else if r.line.contains("/models") {
            stub::ok(serde_json::json!({"data": [{"id": "zen7", "loaded": true}]}))
        } else {
            while !released.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            stub::chat(serde_json::json!({"id": id}))
        }
    });
    (stub, release)
}

#[test]
fn a_request_stopped_while_it_is_decided_leaves_nothing_behind() {
    for request in ["the calculating one", "press 7 then the calculating one"] {
        // The model answers only once the stop is in, however busy the machine.
        let (stub, release) = held_model("c1");
        let r = start(desk(), Mode::Autopilot, &stub.url);
        r.pilot.ask(request);
        deciding(&stub);
        let sent = r.sent();
        r.pilot.stop();
        release.store(true, Ordering::SeqCst);
        r.heard();
        assert_eq!(r.sent(), sent, "\"{request}\"");
        assert!(r.pending().is_empty(), "\"{request}\"");
    }
}

#[test]
fn an_unclear_address_is_asked_about_and_nothing_is_opened() {
    let r = rig(desk(), Mode::Autopilot);
    let said = replies(&r.say("Openfoobar.com"));
    assert!(r.sent().is_empty());
    assert!(
        said.iter().any(|t| t.contains("openfoobar.com")),
        "it does not ask about the address: {said:?}"
    );
}
