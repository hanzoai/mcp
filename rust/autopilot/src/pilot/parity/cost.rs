//! What one request costs: steps taken, reads of the screen and the window
//! list, and calls to a model.

use super::*;

/// One row: a request on a desk, and what it may cost: acts sent, reads of
/// the screen and calls to a model.
fn cost(name: &str, mut desk: Desk, stub: Stub, requests: &[&str], want: (usize, usize, usize)) {
    // A change reaches the screen a moment after the act, as on a real one.
    desk.slow = Duration::from_millis(5);
    let r = start(desk, Mode::Autopilot, &stub.url);
    r.heard();
    {
        let mut d = r.desk.desk();
        (d.looks, d.lists, d.quiet) = (0, 0, 0);
    }
    let began = std::time::Instant::now();
    let mut events = Vec::new();
    for request in requests {
        events.extend(r.say(request));
    }
    let ms = began.elapsed().as_millis();
    let steps = events
        .iter()
        .filter(|e| matches!(e, Event::Ran { ok: true, .. }))
        .count();
    let (looks, lists) = {
        let d = r.desk.desk();
        (d.looks, d.lists)
    };
    println!(
        "COST {name}: steps {steps} acts {} reads {looks} lists {lists} models {} held {} ms {ms}",
        r.sent().len(),
        model_calls(&stub),
        r.pending().len(),
    );
    assert_eq!(
        (r.sent().len(), looks, model_calls(&stub)),
        want,
        "{name}: acts, reads, model calls"
    );
    assert_eq!(r.desk.desk().quiet, 0, "{name}: waited for quiet");
}

/// A model that sees nothing to press.
fn none() -> Stub {
    Stub::on("127.0.0.1", |r| {
        if r.line.contains("/engine/status") {
            crate::brain::stub::ok(
                serde_json::json!({"active_models": [{"id": "zen7", "loaded": true}]}),
            )
        } else if r.line.contains("/models") {
            crate::brain::stub::ok(serde_json::json!({"data": [{"id": "zen7", "loaded": true}]}))
        } else if r.body["grammar"].is_object() {
            crate::brain::stub::ok(serde_json::json!({
                "choices": [{
                    "message": {"content": "0"},
                    "logprobs": {"content": [{"logprob": -0.01}]},
                }]
            }))
        } else {
            crate::brain::stub::chat(serde_json::json!({"id": "none"}))
        }
    })
}

#[test]
fn what_a_request_costs() {
    let pad = || {
        let mut d = desk();
        d.windows = vec![window(1, "notepad", true)];
        let mut body = control(3, Role::Text, "Body", 100, 180);
        body.focused = true;
        d.elements = vec![
            control(1, Role::Button, "New Note", 100, 100),
            control(2, Role::Field, "Title", 100, 140),
            body,
            control(DISPLAY, Role::Text, "display", 200, 200),
        ];
        d
    };
    cost("press a button", desk(), none(), &["press 7"], (1, 1, 0));
    cost(
        "two presses",
        desk(),
        none(),
        &["press 1 then press 7"],
        (2, 2, 0),
    );
    cost("a sum", desk(), none(), &["add 2 and 2"], (4, 4, 0));
    cost("scroll", desk(), none(), &["scroll down"], (2, 1, 0));
    cost(
        "open an application",
        desk(),
        none(),
        &["open notes"],
        (1, 1, 0),
    );
    cost(
        "open then press",
        desk(),
        none(),
        &["open notes then press 7"],
        (2, 2, 0),
    );
    cost("type", pad(), none(), &["type hello"], (1, 1, 0));
    cost(
        "a model's choice",
        pad(),
        none(),
        &["the calculating one"],
        (0, 0, 1),
    );
}
