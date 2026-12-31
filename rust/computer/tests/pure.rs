//! The platform-free rules of the macOS and Windows halves, run on any host.

use hanzo_computer::{Button, Element, Rect, Role};
use std::time::{Duration, Instant};

#[path = "../src/common.rs"]
mod common;
#[path = "../src/macos/rules.rs"]
mod mac;
#[path = "../src/windows/rules.rs"]
mod win;

#[test]
fn the_persons_languages_are_read_first() {
    let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let known = list(&["en-US", "fr-FR", "zh-Hans", "zh-Hant", "de-DE"]);
    let own = list(&["zh-Hant-TW", "fr-CA", "tlh", "fr-FR"]);
    assert_eq!(mac::languages(&own, &known), list(&["zh-Hant", "fr-FR"]));
}

#[test]
fn a_channel_of_a_browser_is_that_browser() {
    for bundle in ["com.google.Chrome.dev", "com.microsoft.edgemac.Beta", "com.brave.Browser.nightly"] {
        assert!(mac::chromium(bundle), "{bundle}");
    }
    assert!(!mac::chromium("com.apple.Safari"));
}

#[test]
fn ids_are_stable_and_distinct_across_processes() {
    assert_eq!(common::id(10, 99), common::id(10, 99));
    assert_ne!(common::id(10, 99), common::id(11, 99));
    assert_ne!(common::id(10, 99), common::id(10, 100));
    assert!((0..1000).all(|n| common::id(n, u64::from(n) << 40) < 1 << 53));
}

#[test]
fn tail_counts_characters() {
    assert_eq!(common::tail("héllo", 4), "éllo");
    assert_eq!(common::tail("ab", 9), "ab");
    assert_eq!(common::tail("ab", 0), "");
}

#[test]
fn returns_and_tabs_are_keys() {
    use common::Piece::*;
    assert_eq!(
        common::pieces("ls -l\r\ncd\tx\n"),
        [Text("ls -l"), Return, Text("cd"), Tab, Text("x"), Return]
    );
    assert_eq!(common::pieces("é"), [Text("é")]);
    assert!(common::pieces("").is_empty());
}

#[test]
fn chunks_keep_surrogate_pairs_together() {
    let runs = common::chunks("ab\u{1f600}c", 3);
    assert_eq!(runs.iter().map(Vec::len).collect::<Vec<_>>(), [2, 3]);
    assert_eq!(String::from_utf16(&runs.concat()).unwrap(), "ab\u{1f600}c");
}

#[test]
fn open_targets() {
    use common::Target::*;
    for (text, kind) in [
        ("https://hanzo.ai", Url),
        ("mailto:a@b.c", Url),
        ("/Applications/Safari.app", Path),
        ("~/notes.txt", Path),
        ("C:\\x.exe", Path),
        ("com.apple.Safari", Bundle),
        ("Google Chrome", Name),
        ("notepad.exe", Name),
    ] {
        assert_eq!(common::target(text), kind, "{text}");
    }
}

#[test]
fn cache_expires_and_clears() {
    let mut cache = common::Cache::new();
    let start = Instant::now();
    let ttl = Duration::from_millis(250);
    cache.put(1u64, 'a', 7, start, ttl);
    assert_eq!(
        cache.get(&1, start + Duration::from_millis(200)),
        Some((7, 'a'))
    );
    assert_eq!(cache.get(&1, start + ttl), None);
    cache.clear();
    assert_eq!(cache.get(&1, start), None);
}

#[test]
fn changes_disturb_their_process_and_the_person_disturbs_all() {
    let changes = common::Changes::default();
    let stamp = changes.stamp();
    changes.changed(1);
    assert!(!changes.quiet(1, stamp));
    assert!(changes.quiet(2, stamp));
    changes.person();
    assert!(!changes.quiet(2, stamp));
    assert!(changes.quiet(1, changes.stamp()));
}

#[test]
fn a_wait_ends_on_a_change_or_on_time() {
    let changes = std::sync::Arc::new(common::Changes::default());
    let stamp = changes.stamp();
    assert!(!changes.wait(stamp, Duration::from_millis(10)));
    let other = changes.clone();
    let sender = std::thread::spawn(move || other.changed(1));
    assert!(changes.wait(stamp, Duration::from_secs(5)));
    sender.join().unwrap();
    // What happened before the call is not slept through.
    assert!(changes.wait(stamp, Duration::ZERO));
}

fn element(role: Role, name: &str, x: i32, y: i32, on: Option<bool>) -> Element {
    Element {
        id: 0,
        role,
        name: name.into(),
        value: None,
        rect: Rect { x, y, w: 40, h: 20 },
        window: 0,
        pid: 0,
        enabled: true,
        focused: false,
        showing: true,
        secret: false,
        on,
        within: Vec::new(),
    }
}

#[test]
fn a_switch_takes_the_name_on_its_line() {
    let mut found = [
        element(Role::Text, "Wi-Fi", 0, 0, None),
        element(Role::Text, "Bluetooth", 0, 40, None),
        element(Role::Check, "", 300, 42, Some(false)),
        element(Role::Check, "", 300, 200, Some(true)),
        element(Role::Button, "", 300, 40, None),
    ];
    common::label_switches(&mut found);
    let names: Vec<_> = found[2..].iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["Bluetooth", "", ""]);
}

#[test]
fn mac_switches_and_marks() {
    assert_eq!(mac::switched("1"), Some(true));
    assert_eq!(mac::switched("false"), Some(false));
    assert_eq!(mac::switched("2"), None);
    assert_eq!(mac::marked("\u{2713}"), Some(true));
    assert_eq!(mac::marked("-"), None);
    assert_eq!(mac::marked(""), None);
}

#[test]
fn recognized_boxes_and_maximized_windows() {
    let area = Rect {
        x: 100,
        y: 100,
        w: 200,
        h: 100,
    };
    // Shares are measured from the bottom left.
    let top = mac::placed(area, 0.0, 0.9, 0.5, 0.1);
    assert_eq!((top.x, top.y, top.w, top.h), (100, 100, 100, 10));
    let display = Rect {
        x: 0,
        y: 0,
        w: 1000,
        h: 800,
    };
    let dock = |x, y, w, h| Some(Rect { x, y, w, h });
    let free = |d| {
        let r = mac::usable(display, 24, d);
        (r.x, r.y, r.w, r.h)
    };
    assert_eq!(free(None), (0, 24, 1000, 776));
    assert_eq!(free(dock(200, 730, 600, 70)), (0, 24, 1000, 706));
    assert_eq!(free(dock(0, 100, 70, 600)), (70, 24, 930, 776));
    assert_eq!(free(dock(930, 100, 70, 600)), (0, 24, 930, 776));
    // A hidden dock waits off the display.
    assert_eq!(free(dock(200, 900, 600, 70)), (0, 24, 1000, 776));
}

#[test]
fn windows_menu_names_and_pictures() {
    assert_eq!(win::menu_label("&Save\tCtrl+S"), "Save");
    assert_eq!(win::menu_label("Find && &Replace..."), "Find & Replace...");
    let two_by_two = [0u8, 0, 0, 255, 4, 4, 4, 255, 8, 8, 8, 255, 12, 12, 12, 255];
    assert_eq!(
        win::shrink(&two_by_two, 2, 2, 2),
        (vec![6, 6, 6, 255], 1, 1)
    );
}

#[test]
fn a_refusal_is_not_asked_again_until_in_front() {
    let mut asked = common::Subscriptions::default();
    assert!(asked.want(1) && asked.want(2));
    assert!(!asked.want(1), "asked once while it has not answered");
    assert!(!asked.heard(1));
    asked.answered(1, true);
    asked.answered(2, false);
    assert!(asked.heard(1) && !asked.heard(2));
    assert!(!asked.want(1) && !asked.want(2));
    asked.front(2);
    assert!(asked.want(2), "in front again");
    asked.answered(2, false);
    asked.front(2);
    assert!(!asked.want(2), "it never left the front");
    asked.front(1);
    asked.front(2);
    assert!(asked.want(2));
    assert_eq!(asked.keep(|k| k == 2), [1]);
    assert!(!asked.none() && !asked.heard(1));
    assert_eq!(asked.keep(|_| false), [2]);
    assert!(asked.none());
}

#[test]
fn tabs_remember_their_terminals() {
    let mut tabs = common::Tabs::default();
    tabs.learn(&[(1, true), (2, false)], &[10, 11]);
    tabs.learn(&[(1, false), (2, true)], &[20]);
    assert_eq!(tabs.terminals(1), [10, 11]);
    assert_eq!(tabs.tab_of(20), Some(2));
    // No single selected tab teaches nothing.
    tabs.learn(&[(1, true), (2, true)], &[30]);
    assert_eq!(tabs.tab_of(30), None);
    // A terminal that moved belongs to its new tab only.
    tabs.learn(&[(3, true)], &[20]);
    assert_eq!(tabs.tab_of(20), Some(3));
    assert!(tabs.terminals(2).is_empty());
}

#[test]
fn mac_roles() {
    assert_eq!(mac::role("AXTextArea", "", true, false), Role::Terminal);
    assert_eq!(mac::role("AXTextArea", "", false, false), Role::Field);
    assert_eq!(mac::role("AXRadioButton", "", false, true), Role::Tab);
    assert_eq!(mac::role("AXRadioButton", "", false, false), Role::Radio);
    assert_eq!(mac::role("AXGroup", "", false, false), Role::Other);
    assert!(mac::secret("AXSecureTextField"));
    assert!(mac::terminal("com.mitchellh.ghostty") && mac::chromium("com.google.Chrome"));
}

#[test]
fn mac_keys() {
    assert_eq!(mac::keycode("Command"), Some(0x37));
    assert_eq!(mac::keycode("T"), Some(0x11));
    assert_eq!(mac::keycode("nope"), None);
    assert_eq!(mac::flag(0x37), 1 << 20);
    assert_eq!(mac::flag(0x11), 0);
}

#[test]
fn windows_roles_and_keys() {
    assert_eq!(
        win::role(50025, "TermControl", "CASCADIA_HOSTING_WINDOW_CLASS", true),
        Role::Terminal
    );
    assert_eq!(
        win::role(50030, "", "ConsoleWindowClass", true),
        Role::Terminal
    );
    assert_eq!(win::role(50030, "", "Notepad", true), Role::Field);
    assert_eq!(win::role(50019, "", "x", false), Role::Tab);
    assert_eq!(win::key("F5"), Some((0x74, false)));
    assert_eq!(win::key("f"), None);
    assert_eq!(win::key("f25"), None);
    assert_eq!(win::key("Left"), Some((0x25, true)));
}

#[test]
fn windows_coordinates_and_pixels() {
    // A second monitor left of the primary one gives a negative origin.
    assert_eq!(win::normalize(-1920, -1920, 3840), 0);
    assert_eq!(win::normalize(1919, -1920, 3840), 65535);
    assert_eq!(win::normalize(9999, -1920, 3840), 65535);
    assert_eq!(win::rgba(vec![1, 2, 3, 0]), [3, 2, 1, 255]);
    let r = Rect {
        x: -10,
        y: 0,
        w: 20,
        h: 10,
    };
    assert!(r.holds(r.center().0, r.center().1));
}

#[test]
fn a_picture_is_reordered_and_halved() {
    // Two by two pixels, blue green red alpha.
    let bytes = [
        10, 20, 30, 255, 20, 30, 40, 255, //
        30, 40, 50, 255, 40, 50, 60, 255,
    ];
    let source = common::Bgra {
        bytes: &bytes,
        stride: 8,
        w: 2,
        h: 2,
    };
    let mut whole = [0; 16];
    source.scaled((0, 0), 1.0, &mut whole, 8, (2, 2));
    assert_eq!(whole[..8], [30, 20, 10, 255, 40, 30, 20, 255]);
    let mut half = [0; 4];
    source.scaled((0, 0), 2.0, &mut half, 4, (1, 1));
    assert_eq!(half, [45, 35, 25, 255]);
    // A part, and past the edge the last pixel again.
    let mut part = [0; 8];
    source.scaled((1, 1), 1.0, &mut part, 8, (2, 1));
    assert_eq!(part, [60, 50, 40, 255, 60, 50, 40, 255]);
}

#[test]
fn a_drifting_pointer_is_not_the_person() {
    let rest = common::Rest::default();
    rest.set(-500, 300);
    assert!(!rest.left(-492, 306));
    // Small steps add up from where it rested, not from the last one.
    assert!(rest.left(-487, 300));
    assert!(!rest.left(-487, 312));
    assert!(rest.left(-487, 313));
}

#[test]
fn clicks_close_together_count_up_as_a_double_click_does() {
    let mut run = mac::Streak::default();
    let start = Instant::now();
    let after = |ms| start + Duration::from_millis(ms);
    assert_eq!(run.next(after(0), (10, 10), Button::Left), 1);
    assert_eq!(run.next(after(120), (12, 9), Button::Left), 2);
    assert_eq!(run.next(after(240), (12, 9), Button::Left), 3);
    assert_eq!(run.next(after(1000), (12, 9), Button::Left), 1, "later");
    assert_eq!(run.next(after(1100), (40, 9), Button::Left), 1, "elsewhere");
    assert_eq!(
        run.next(after(1200), (40, 9), Button::Right),
        1,
        "another button"
    );
}
