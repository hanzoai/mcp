//! Text counts as entered only when the field shows it.

use super::*;

const FIELD: u64 = 40;

/// The desk with a field that has the keyboard and holds `value`.
fn field(value: &str) -> Desk {
    let mut d = desk();
    let mut e = control(FIELD, Role::Field, "name", 200, 40);
    e.focused = true;
    e.value = Some(value.into());
    d.elements.push(e);
    d
}

fn done(events: &[Event]) -> Option<bool> {
    events.iter().find_map(|e| match e {
        Event::Ran { ok, .. } => Some(*ok),
        _ => None,
    })
}

#[test]
fn text_that_reaches_the_field_is_done_and_text_that_does_not_is_not() {
    for (held, deaf) in [
        ("", false),
        ("hello world", false),
        // Already there before, so only a change could show it arrived.
        ("Batch-Runner", true),
    ] {
        let mut d = field(held);
        d.deaf = deaf;
        let r = rig(d, Mode::Autopilot);
        let events = r.say("type Runner");
        assert_eq!(done(&events), Some(!deaf), "{held:?}: {events:?}");
        assert_eq!(
            r.sent(),
            [Act::Type {
                text: "Runner".into()
            }]
        );
    }
}

/// A selection replaced by the same text leaves the field as it was, and the
/// text is in it all the same.
#[test]
fn text_replaced_by_the_same_text_counts_as_entered() {
    let mut d = field("hello");
    d.deaf = true;
    let r = rig(d, Mode::Autopilot);
    let events = r.say("type hello");
    assert_eq!(done(&events), Some(true), "{events:?}");
}

/// A field that does not say what is in it is seen in the window's picture.
#[test]
fn text_in_a_field_that_says_nothing_is_seen_in_the_picture() {
    for deaf in [false, true] {
        let mut d = field("");
        (d.mute, d.deaf) = (true, deaf);
        let r = rig(d, Mode::Autopilot);
        let events = r.say("type Runner");
        assert_eq!(done(&events), Some(!deaf), "{events:?}");
    }
}
