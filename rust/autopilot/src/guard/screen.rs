//! What acting on a window's controls risks.

use crate::{Element, Risk, Role, Window};

/// Words on a control that commit to something.
const FINAL: &[&str] = &[
    "delete",
    "remove",
    "erase",
    "trash",
    "destroy",
    "drop",
    "send",
    "publish",
    "post",
    "tweet",
    "share",
    "invite",
    "pay",
    "buy",
    "purchase",
    "checkout",
    "order",
    "subscribe",
    "unsubscribe",
    "transfer",
    "withdraw",
    "deposit",
    "deploy",
    "merge",
    "push",
    "release",
    "sign",
    "grant",
    "allow",
    "approve",
    "authorize",
    "authorise",
    "trust",
    "agree",
    "accept",
    "confirm",
    "submit",
    "apply",
    "ok",
    "okay",
    "yes",
    "continue",
    "proceed",
    "done",
    "finish",
    "run",
    "install",
    "uninstall",
    "enable",
    "disable",
    "format",
    "reset",
    "discard",
    "overwrite",
    "replace",
    "revoke",
    "shutdown",
    "restart",
    "reboot",
    "quit",
    "logout",
    "save",
    "upload",
    "download",
    "empty",
    "clean",
    "wipe",
    "kill",
    "terminate",
    "execute",
];

/// Words on a control whose effect stays here and can be taken back.
const EASY: &[&str] = &[
    "close", "cancel", "back", "forward", "reload", "refresh", "new", "tab", "search", "find",
    "open", "next", "previous", "zoom", "in", "out", "copy", "paste", "undo", "redo", "view",
    "help", "play", "pause", "stop", "add", "minimize", "maximize", "expand", "collapse", "show",
    "hide", "menu", "more", "options", "home", "window", "file", "edit", "equals", "plus",
    "minus", "multiply", "divide", "point", "decimal", "percent", "zero", "one", "two", "three",
    "four", "five", "six", "seven", "eight", "nine",
];

pub(crate) fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// A digit or an operator of a keypad.
fn keypad(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 3
        && name
            .chars()
            .all(|c| c.is_ascii_digit() || "+-−×÷*/=.,%".contains(c))
}

/// The person's own words name this control.
fn named(asked: &str, name: &str) -> bool {
    let want = words(name);
    !want.is_empty()
        && words(asked)
            .windows(want.len())
            .any(|w| w == want.as_slice())
}

/// What pressing `element` risks. `asked` is the person's request.
pub fn press(element: &Element, asked: &str) -> Risk {
    let name = element.name.trim();
    let parts = words(name);
    let joined = parts.concat();
    if parts.iter().any(|w| FINAL.contains(&w.as_str())) || FINAL.contains(&joined.as_str()) {
        return Risk::Final;
    }
    match element.role {
        Role::Tab | Role::Field | Role::Menu | Role::Terminal => Risk::Undo,
        _ if keypad(name) => Risk::Undo,
        _ if !name.is_ascii() && parts.iter().any(|w| !w.is_ascii()) && !named(asked, name) => {
            Risk::Final
        }
        _ if !parts.is_empty() && parts.iter().all(|w| EASY.contains(&w.as_str())) => Risk::Undo,
        _ if named(asked, name) => Risk::Undo,
        _ => Risk::Final,
    }
}

/// A window of the system that asks for a password or a permission.
pub fn guarded(window: &Window) -> bool {
    let app = window.app.to_lowercase();
    let title = window.title.to_lowercase();
    [
        "polkit",
        "pkexec",
        "gcr-prompter",
        "securityagent",
        "coreauth",
        "consent.exe",
        "credentialui",
        "pinentry",
        "usernotificationcenter",
        "universalaccessauthwarn",
        "tccd",
    ]
    .iter()
    .any(|a| app.contains(a))
        || [
            "authentication required",
            "authenticate",
            "wants to make changes",
            "would like to access",
            "would like to control",
            "enter password",
            "unlock keyring",
            "unlock login keyring",
            "user account control",
            "windows security",
        ]
        .iter()
        .any(|t| title.contains(t))
}

/// A terminal emulator's window.
pub fn terminal(window: &Window) -> bool {
    let app = window.app.to_lowercase();
    [
        "terminal",
        "iterm",
        "ghostty",
        "kitty",
        "alacritty",
        "wezterm",
        "konsole",
        "tilix",
        "xterm",
        "ptyxis",
        "console",
        "powershell",
        "cmd.exe",
    ]
    .iter()
    .any(|a| app.contains(a))
}

/// A window that shows pages from elsewhere.
pub fn web(window: &Window) -> bool {
    let app = window.app.to_lowercase();
    [
        "chrome", "chromium", "firefox", "safari", "brave", "msedge", "microsoft edge", "opera",
        "vivaldi", "librewolf", "epiphany", "webkit", "arc", "zen",
    ]
    .iter()
    .any(|b| {
        if b.len() > 4 {
            app.contains(b)
        } else {
            app.split(|c: char| !c.is_alphanumeric()).any(|w| w == *b)
        }
    })
}

/// A web address, or an installed application, to open. Nothing else is
/// opened: a bare word would be run as a program.
pub fn open(target: &str, apps: &[String]) -> Result<Risk, &'static str> {
    let lower = target.to_ascii_lowercase();
    let clean = target.is_ascii() && !target.chars().any(|c| c.is_control()) && target == target.trim();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        // A query or a user part can carry data out or act on a signed-in site.
        return Ok(if !clean || rest.contains(['?', '@', '#', '%', ' ']) {
            Risk::Final
        } else {
            Risk::Undo
        });
    }
    if lower.contains("://") {
        return Ok(Risk::Final);
    }
    if apps.iter().any(|a| a == target) {
        Ok(Risk::Undo)
    } else {
        Err("no application of that name is installed")
    }
}

/// What a chord risks in a window that is not a terminal prompt.
pub fn chord(keys: &[String], in_terminal: bool) -> Risk {
    let mut k: Vec<String> = keys.iter().map(|k| k.to_ascii_lowercase()).collect();
    if let Some(first) = k.first_mut() {
        if first == "cmd" || first == "meta" {
            *first = "ctrl".into();
        }
    }
    let joined = k.join("+");
    match joined.as_str() {
        "escape" | "tab" | "shift+tab" | "up" | "down" | "left" | "right" | "pageup"
        | "pagedown" | "home" | "end" => Risk::Read,
        _ if in_terminal => match joined.as_str() {
            "ctrl+shift+t" | "ctrl+t" => Risk::Undo,
            _ => Risk::Final,
        },
        "ctrl+t" | "ctrl+n" | "ctrl+w" | "ctrl+shift+t" | "ctrl+l" | "ctrl+f" | "ctrl+c"
        | "ctrl+v" | "ctrl+a" | "ctrl+z" | "ctrl+y" | "ctrl+r" | "ctrl++" | "ctrl+=" | "ctrl+-"
        | "ctrl+0" | "ctrl+tab" | "alt+tab" | "alt+left" | "alt+right" | "alt+f4" | "f5"
        | "backspace" => Risk::Undo,
        _ => Risk::Final,
    }
}
