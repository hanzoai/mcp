//! What one request costs: steps taken, reads of the screen and the window
//! list, and calls to a model.

use super::*;

/// One row: a request on a desk, and what it may cost: acts sent, reads of
/// the screen and calls to a model.
fn cost(name: &str, mut desk: Desk, requests: &[&str], want: (usize, usize, usize)) {
    // A change reaches the screen a moment after the act, as on a real one.
    desk.slow = Duration::from_millis(5);
    let stub = Stub::hanzod("zen7", serde_json::json!({"id": "none"}));
    let r = start(desk, Mode::Autopilot, &stub.url);
    r.heard();
    {
        let mut d = r.desk.desk();
        (d.looks, d.lists) = (0, 0);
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
    cost("press a button", desk(), &["press 7"], (1, 1, 0));
    cost("two presses", desk(), &["press 1 then press 7"], (2, 2, 0));
    cost("a sum", desk(), &["add 2 and 2"], (4, 4, 0));
    cost("scroll", desk(), &["scroll down"], (1, 1, 0));
    cost("open an application", desk(), &["open notes"], (1, 1, 0));
    cost(
        "open then press",
        desk(),
        &["open notes then press 7"],
        (2, 2, 0),
    );
    cost("type", pad(), &["type hello"], (1, 1, 0));
    cost(
        "a model's choice",
        pad(),
        &["the calculating one"],
        (0, 0, 1),
    );
}
