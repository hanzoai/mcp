//! What macOS calls things. No platform calls.

use crate::{Button, Rect, Role};
use std::time::{Duration, Instant};

/// Clicks of one button this close in time and place run together, as a double
/// click does.
const AGAIN: Duration = Duration::from_millis(500);
const NEAR: i32 = 4;

/// The clicks so far in a run. An event posted to macOS must say its place in
/// it: two that each say 1 are two single clicks.
#[derive(Default)]
pub struct Streak {
    last: Option<(Instant, (i32, i32), Button)>,
    count: i64,
}

impl Streak {
    /// The place of a click at `at` in its run.
    pub fn next(&mut self, now: Instant, at: (i32, i32), button: Button) -> i64 {
        let again = self.last.is_some_and(|(then, was, same)| {
            same == button
                && now.duration_since(then) <= AGAIN
                && (was.0 - at.0).abs() <= NEAR
                && (was.1 - at.1).abs() <= NEAR
        });
        self.count = if again { self.count + 1 } else { 1 };
        self.last = Some((now, at, button));
        self.count
    }
}

/// Applications whose text areas are terminals.
const TERMINALS: &[&str] = &[
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "com.github.wez.wezterm",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "dev.warp.Warp-Stable",
    "co.zeit.hyper",
];

/// Browsers that build their page tree only when asked. A channel of one (beta,
/// dev, canary) has its identifier with more after it.
const CHROMIUM: &[&str] = &[
    "com.google.Chrome",
    "org.chromium.Chromium",
    "com.brave.Browser",
    "com.microsoft.edgemac",
    "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera",
    "company.thebrowser.Browser",
];

pub fn terminal(bundle: &str) -> bool {
    TERMINALS.contains(&bundle)
}

pub fn chromium(bundle: &str) -> bool {
    CHROMIUM.iter().any(|family| bundle.starts_with(family))
}

pub fn secret(subrole: &str) -> bool {
    subrole == "AXSecureTextField"
}

/// `tabbed` is set for the children of a tab group.
pub fn role(ax: &str, subrole: &str, terminal: bool, tabbed: bool) -> Role {
    match ax {
        "AXButton" | "AXMenuButton" | "AXPopUpButton" | "AXDisclosureTriangle" => {
            if subrole == "AXTabButton" {
                Role::Tab
            } else {
                Role::Button
            }
        }
        "AXLink" => Role::Link,
        "AXTextArea" if terminal => Role::Terminal,
        "AXTextField" | "AXTextArea" | "AXComboBox" => Role::Field,
        "AXCheckBox" | "AXSwitch" => Role::Check,
        "AXRadioButton" if tabbed || subrole == "AXTabButton" => Role::Tab,
        "AXRadioButton" => Role::Radio,
        "AXMenu" | "AXMenuBar" => Role::Menu,
        "AXMenuItem" | "AXMenuBarItem" | "AXRow" | "AXCell" => Role::Item,
        "AXSlider" | "AXIncrementor" => Role::Slider,
        "AXImage" => Role::Image,
        "AXStaticText" | "AXHeading" => Role::Text,
        _ => Role::Other,
    }
}

/// Whether a switch, check box or radio button with this value is on; mixed is
/// neither.
pub fn switched(value: &str) -> Option<bool> {
    match value {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

/// Whether a menu command's mark says it is checked. A dash marks a mix.
pub fn marked(mark: &str) -> Option<bool> {
    (!mark.is_empty() && mark != "-").then_some(true)
}

/// A box given in shares of `area` from its bottom left corner, as text
/// recognition reports it, in the units of `area`.
pub fn placed(area: Rect, x: f64, y: f64, w: f64, h: f64) -> Rect {
    let (width, height) = (f64::from(area.w), f64::from(area.h));
    Rect {
        x: area.x + (x * width).round() as i32,
        y: area.y + ((1.0 - y - h) * height).round() as i32,
        w: (w * width).round() as i32,
        h: (h * height).round() as i32,
    }
}

/// The part of a display a maximized window takes: below a bar `top` high, and
/// clear of a dock along one of its other edges.
pub fn usable(display: Rect, top: i32, dock: Option<Rect>) -> Rect {
    let mut out = Rect {
        y: display.y + top,
        h: display.h - top,
        ..display
    };
    // A hidden dock waits outside the display and takes nothing.
    let Some(dock) = dock.filter(|d| display.holds(d.center().0, d.center().1)) else {
        return out;
    };
    if dock.w > dock.h {
        out.h = dock.y - out.y;
    } else if dock.center().0 < display.center().0 {
        out.w -= dock.x + dock.w - out.x;
        out.x = dock.x + dock.w;
    } else {
        out.w = dock.x - out.x;
    }
    out
}

/// Of the reader's languages, those the person has, in the person's order. A
/// language matches by its first part, and by script where both name one.
pub fn languages(own: &[String], known: &[String]) -> Vec<String> {
    fn parts(tag: &str) -> (&str, Option<&str>) {
        let mut parts = tag.split('-');
        let language = parts.next().unwrap_or_default();
        (language, parts.find(|p| p.len() == 4))
    }
    let mut out: Vec<String> = Vec::new();
    for mine in own {
        let (language, script) = parts(mine);
        let fits = |k: &&String| {
            let (other, written) = parts(k);
            other == language && (script.is_none() || written.is_none() || script == written)
        };
        let exact = known.iter().find(|k| *k == mine);
        if let Some(found) = exact.or_else(|| known.iter().find(fits)) {
            if !out.contains(found) {
                out.push(found.clone());
            }
        }
    }
    out
}

/// Virtual key code of a key by name, on the ANSI layout.
#[rustfmt::skip]
pub fn keycode(key: &str) -> Option<u16> {
    let code = match key.to_ascii_lowercase().as_str() {
        "a" => 0x00, "s" => 0x01, "d" => 0x02, "f" => 0x03, "h" => 0x04, "g" => 0x05,
        "z" => 0x06, "x" => 0x07, "c" => 0x08, "v" => 0x09, "b" => 0x0b, "q" => 0x0c,
        "w" => 0x0d, "e" => 0x0e, "r" => 0x0f, "y" => 0x10, "t" => 0x11,
        "1" => 0x12, "2" => 0x13, "3" => 0x14, "4" => 0x15, "6" => 0x16, "5" => 0x17,
        "=" => 0x18, "9" => 0x19, "7" => 0x1a, "-" => 0x1b, "8" => 0x1c, "0" => 0x1d,
        "]" => 0x1e, "o" => 0x1f, "u" => 0x20, "[" => 0x21, "i" => 0x22, "p" => 0x23,
        "return" | "enter" | "\n" | "\r" => 0x24,
        "l" => 0x25, "j" => 0x26, "'" => 0x27, "k" => 0x28, ";" => 0x29, "\\" => 0x2a,
        "," => 0x2b, "/" => 0x2c, "n" => 0x2d, "m" => 0x2e, "." => 0x2f,
        "tab" | "\t" => 0x30,
        "space" | " " => 0x31,
        "`" => 0x32,
        "backspace" | "\x08" => 0x33,
        "escape" | "esc" => 0x35,
        "command" | "cmd" | "meta" | "super" | "win" => 0x37,
        "shift" | "shiftleft" => 0x38,
        "capslock" => 0x39,
        "option" | "alt" | "optionleft" | "altleft" => 0x3a,
        "control" | "ctrl" | "ctrlleft" => 0x3b,
        "shiftright" => 0x3c,
        "optionright" | "altright" => 0x3d,
        "ctrlright" => 0x3e,
        "fn" => 0x3f,
        "f5" => 0x60, "f6" => 0x61, "f7" => 0x62, "f3" => 0x63, "f8" => 0x64, "f9" => 0x65,
        "f11" => 0x67, "f10" => 0x6d, "f12" => 0x6f,
        "home" => 0x73, "pageup" => 0x74, "delete" | "del" => 0x75, "f4" => 0x76,
        "end" => 0x77, "f2" => 0x78, "pagedown" => 0x79, "f1" => 0x7a,
        "left" => 0x7b, "right" => 0x7c, "down" => 0x7d, "up" => 0x7e,
        _ => return None,
    };
    Some(code)
}

/// The event flag a modifier key holds down, zero for any other key.
pub fn flag(code: u16) -> u64 {
    match code {
        0x38 | 0x3c => 1 << 17,
        0x3b | 0x3e => 1 << 18,
        0x3a | 0x3d => 1 << 19,
        0x37 => 1 << 20,
        0x3f => 1 << 23,
        _ => 0,
    }
}
