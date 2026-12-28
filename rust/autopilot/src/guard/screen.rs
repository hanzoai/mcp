//! What acting on a window's controls risks.

use crate::{Element, Risk, Window};

/// Words on a control that send, pay, delete or give a permission: what cannot
/// be taken back.
const FINAL: &[&str] = &[
    // sends
    "send",
    "publish",
    "post",
    "tweet",
    "share",
    "invite",
    "submit",
    "reply",
    "upload",
    "deploy",
    "push",
    "release",
    // pays
    "pay",
    "buy",
    "purchase",
    "checkout",
    "order",
    "subscribe",
    "transfer",
    "withdraw",
    "deposit",
    // deletes
    "delete",
    "remove",
    "erase",
    "trash",
    "destroy",
    "drop",
    "discard",
    "empty",
    "wipe",
    "overwrite",
    "format",
    "reset",
    "uninstall",
    "revoke",
    "merge",
    // gives a permission
    "allow",
    "grant",
    "authorize",
    "authorise",
    "approve",
    "trust",
];

/// Words that agree to whatever a dialog says.
const AGREE: &[&str] = &[
    "ok", "okay", "yes", "confirm", "continue", "proceed", "accept", "replace",
];

pub(crate) fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether any of these words sends, pays or deletes.
pub fn commits(text: &str) -> bool {
    let parts = words(text);
    parts.iter().any(|w| FINAL.contains(&w.as_str())) || FINAL.contains(&parts.concat().as_str())
}

/// What pressing `element` risks. `about` is what its window says it is for.
pub fn press(element: &Element, about: &str) -> Risk {
    let name = &element.name;
    let agrees = words(name).iter().any(|w| AGREE.contains(&w.as_str()));
    if commits(name) || (agrees && commits(about)) {
        Risk::Final
    } else {
        Risk::Undo
    }
}

/// A window where Enter sends what was typed: a page, a chat or a mail program.
pub fn sends(window: &Window) -> bool {
    let app = window.app.to_lowercase();
    web(window)
        || [
            "slack",
            "discord",
            "telegram",
            "signal",
            "whatsapp",
            "messages",
            "mail",
            "thunderbird",
            "outlook",
            "teams",
            "evolution",
            "geary",
            "element",
        ]
        .iter()
        .any(|a| app.contains(a))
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
        "chrome",
        "chromium",
        "firefox",
        "safari",
        "brave",
        "msedge",
        "microsoft edge",
        "opera",
        "vivaldi",
        "librewolf",
        "epiphany",
        "webkit",
        "arc",
        "zen",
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
    let clean =
        target.is_ascii() && !target.chars().any(|c| c.is_control()) && target == target.trim();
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

/// What a chord risks in a window that is not a terminal prompt. `sends` says
/// Enter sends here.
pub fn chord(keys: &[String], in_terminal: bool, sends: bool) -> Risk {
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
        "ctrl+shift+t" | "ctrl+t" => Risk::Undo,
        _ if in_terminal => Risk::Final,
        "enter" | "return" if sends => Risk::Final,
        "ctrl+enter" | "ctrl+return" | "shift+delete" => Risk::Final,
        _ => Risk::Undo,
    }
}
