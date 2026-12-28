//! A letter in a chord is the key that types it on the person's layout.

use hanzo_computer::Role;

#[path = "../src/macos/rules.rs"]
#[allow(dead_code)]
mod mac;

/// On a French layout the key at `Q`'s place types `a`: a code fixed for the
/// letter would turn select-all into quit.
#[test]
fn a_letters_key_is_not_fixed_to_one_layout() {
    for letter in ["a", "q", "z", "w", "m"] {
        assert_eq!(mac::keycode(letter), None, "{letter}");
    }
}

#[test]
fn keys_with_names_are_the_same_on_every_layout() {
    for (name, code) in [("enter", 0x24), ("escape", 0x35)] {
        assert_eq!(mac::keycode(name), Some(code), "{name}");
    }
}
