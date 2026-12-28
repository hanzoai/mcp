//! A request as it arrives, typed or said, before anything is planned.

use super::*;

#[test]
fn reload_this_page_is_one_key_and_no_model() {
    let stub = first_choice();
    // Only an application that shows pages has one to reload.
    let mut d = desk();
    d.windows = vec![window(1, "Safari", true)];
    let r = start(d, Mode::Autopilot, &stub.url);
    r.say("Reload this page");
    assert_eq!(r.sent(), [keys(&[COMMAND, "r"])]);
    assert_eq!(model_calls(&stub), 0);
}

#[test]
fn a_question_about_the_page_is_answered() {
    let stub = Stub::hanzod(
        "zen7",
        serde_json::json!({"answer": "It is a page about pizza."}),
    );
    let r = start(desk(), Mode::Autopilot, &stub.url);
    let said = replies(&r.say("what is this page about?"));
    assert!(r.sent().is_empty());
    assert!(said.iter().any(|t| t.contains("pizza")), "{said:?}");
}

#[test]
fn an_empty_request_is_no_request() {
    let r = rig(desk(), Mode::Autopilot);
    let events = r.say("   ");
    assert!(
        events.iter().all(|e| matches!(e, Event::Mode { .. })),
        "{events:?}"
    );
    assert!(r.sent().is_empty());
}

#[test]
fn a_filler_is_no_request() {
    for filler in ["um", "Uh.", "hmm", "okay so", "yeah"] {
        let stub = first_choice();
        let r = start(desk(), Mode::Autopilot, &stub.url);
        let events = r.say(filler);
        assert!(r.sent().is_empty(), "\"{filler}\": {:?}", r.sent());
        assert!(
            replies(&events).is_empty() && proposals(&events).is_empty(),
            "\"{filler}\" was taken up: {events:?}"
        );
        assert_eq!(model_calls(&stub), 0, "\"{filler}\"");
    }
}

#[test]
fn what_is_to_be_typed_keeps_its_own_words_and_capitals() {
    for text in ["Hello World", "turn right", "Give it to Me"] {
        let mut d = desk();
        d.element(DISPLAY).expect("display").focused = true;
        let r = rig(d, Mode::Autopilot);
        r.say(&format!("type {text}"));
        assert_eq!(r.sent(), [typed(text)]);
    }
}

/// An answer is heard as it is written.
#[test]
fn an_answer_is_heard_while_it_is_written() {
    use crate::brain::stub;
    let stub = Stub::on("127.0.0.1", |r| {
        if r.line.contains("/engine/status") {
            stub::ok(serde_json::json!({"active_models": [{"id": "zen7", "loaded": true}]}))
        } else if r.line.contains("/models") {
            stub::ok(serde_json::json!({"data": [{"id": "zen7", "loaded": true}]}))
        } else {
            let events: String = ["{\"answer\": \"A page", " about \\\"pizza", "\\\".\"}"]
                .iter()
                .map(|part| {
                    let delta = serde_json::json!({"choices": [{"delta": {"content": part}}]});
                    format!("data: {delta}\n\n")
                })
                .collect();
            stub::ok(serde_json::Value::String(events + "data: [DONE]\n\n"))
        }
    });
    let r = start(desk(), Mode::Autopilot, &stub.url);
    let events = r.say("what is this page about?");
    let heard: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::Answering { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        heard,
        ["A page", "A page about \"pizza", "A page about \"pizza\"."]
    );
    assert_eq!(replies(&events), ["A page about \"pizza\"."]);
}
