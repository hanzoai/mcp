//! What Windows calls things, and its coordinate and pixel layouts. No platform
//! calls.

use crate::Role;

/// The role of a UI Automation control type (`UIA_*ControlTypeId`). `class` is
/// the element's class, `host` its window's class.
pub fn role(control: i32, class: &str, host: &str, text: bool) -> Role {
    // Windows Terminal's pane, and the console host's text area.
    if class == "TermControl"
        || (host == "ConsoleWindowClass"
            && text
            && matches!(control, 50020 | 50025 | 50030 | 50033))
    {
        return Role::Terminal;
    }
    match control {
        50000 | 50031 => Role::Button,
        50005 => Role::Link,
        50003 | 50004 | 50030 => Role::Field,
        50002 => Role::Check,
        50013 => Role::Radio,
        50009 | 50010 => Role::Menu,
        50007 | 50011 | 50024 | 50029 => Role::Item,
        50019 => Role::Tab,
        50015 | 50016 => Role::Slider,
        50006 => Role::Image,
        50020 => Role::Text,
        _ => Role::Other,
    }
}

/// A virtual key by name and whether it is an extended key. Single printable
/// characters are not here: their key depends on the layout.
pub fn key(name: &str) -> Option<(u16, bool)> {
    let lower = name.to_ascii_lowercase();
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=24).contains(&n).then(|| (0x6f + n, false));
    }
    Some(match lower.as_str() {
        "return" | "enter" | "\n" | "\r" => (0x0d, false),
        "tab" | "\t" => (0x09, false),
        "space" | " " => (0x20, false),
        "backspace" | "\x08" => (0x08, false),
        "escape" | "esc" => (0x1b, false),
        "shift" | "shiftleft" => (0xa0, false),
        "shiftright" => (0xa1, false),
        "control" | "ctrl" | "ctrlleft" => (0xa2, false),
        "ctrlright" => (0xa3, true),
        "alt" | "option" | "altleft" | "optionleft" => (0xa4, false),
        "altright" | "optionright" => (0xa5, true),
        "win" | "cmd" | "command" | "meta" | "super" => (0x5b, true),
        "capslock" => (0x14, false),
        "pageup" => (0x21, true),
        "pagedown" => (0x22, true),
        "end" => (0x23, true),
        "home" => (0x24, true),
        "left" => (0x25, true),
        "up" => (0x26, true),
        "right" => (0x27, true),
        "down" => (0x28, true),
        "insert" => (0x2d, true),
        "delete" | "del" => (0x2e, true),
        _ => return None,
    })
}

/// A menu item's text as a name: the shortcut after the tab and the `&` that
/// marks a mnemonic removed, `&&` kept as one `&`.
pub fn menu_label(text: &str) -> String {
    let text = text.split('\t').next().unwrap_or_default();
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

/// RGBA reduced by a whole factor, each pixel the mean of a square of them.
pub fn shrink(rgba: &[u8], width: usize, height: usize, by: usize) -> (Vec<u8>, usize, usize) {
    let (w, h) = (width / by, height / by);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0usize; 4];
            for row in 0..by {
                for column in 0..by {
                    let at = ((y * by + row) * width + x * by + column) * 4;
                    for (total, &value) in sum.iter_mut().zip(&rgba[at..at + 4]) {
                        *total += usize::from(value);
                    }
                }
            }
            out.extend(sum.map(|total| (total / (by * by)) as u8));
        }
    }
    (out, w, h)
}

/// A screen pixel as `SendInput`'s 0..=65535 position across the virtual
/// desktop, which starts at `origin` and is `span` pixels long.
pub fn normalize(at: i32, origin: i32, span: i32) -> i32 {
    let span = i64::from(span.max(2)) - 1;
    let at = i64::from(at.saturating_sub(origin)).clamp(0, span);
    ((at * 65535 + span / 2) / span) as i32
}

/// GDI's BGRX rows as opaque RGBA.
pub fn rgba(mut pixels: Vec<u8>) -> Vec<u8> {
    for p in pixels.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
    pixels
}
