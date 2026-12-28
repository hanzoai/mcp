//! The platform-free rules of the macOS and Windows halves, run on any host.

use hanzo_computer::{Rect, Role};
use std::time::{Duration, Instant};

#[path = "../src/common.rs"]
mod common;
#[path = "../src/macos/rules.rs"]
mod mac;
#[path = "../src/windows/rules.rs"]
mod win;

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
    let mut cache = common::Cache::new(Duration::from_millis(250));
    let start = Instant::now();
    cache.put(1u64, 'a', start);
    assert_eq!(cache.get(&1, start + Duration::from_millis(200)), Some('a'));
    assert_eq!(cache.get(&1, start + Duration::from_millis(250)), None);
    cache.clear();
    assert_eq!(cache.get(&1, start), None);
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
