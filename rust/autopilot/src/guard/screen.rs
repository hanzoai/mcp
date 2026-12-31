//! What acting on a window's controls risks.

use super::lexicon;
use crate::{Element, Risk, Role, Window};

pub(crate) fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// What pressing `element` risks. `about` is what its window says it is for.
pub fn press(element: &Element, about: &str) -> Risk {
    let name = &element.name;
    if lexicon::commits(name) || (lexicon::agrees(name) && lexicon::lasting(about)) {
        Risk::Final
    } else {
        Risk::Undo
    }
}

/// Whether these keys press the control that holds the keyboard.
pub fn activates(keys: &[String], role: Role) -> bool {
    matches!(keys, [key] if ["enter", "return", "space"].iter().any(|k| key.eq_ignore_ascii_case(k)))
        && matches!(
            role,
            Role::Button | Role::Link | Role::Check | Role::Radio | Role::Menu | Role::Item
        )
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
            // Mail and message programs under the names they go by elsewhere.
            "nachrichten",
            "messaggi",
            "mensajes",
            "courrier",
            "correo",
            "poczta",
            "wiadomości",
            "почта",
            "сообщения",
            "メール",
            "メッセージ",
            "邮件",
            "郵件",
            "訊息",
            "메일",
            "메시지",
        ]
        .iter()
        .any(|a| app.contains(a))
        // Chat programs whose names are too short or common to find inside another.
        || [
            "line",
            "lark",
            "wechat",
            "kakaotalk",
            "카카오톡",
            "微信",
            "飞书",
            "飛書",
            "钉钉",
            "釘釘",
            "信息",
        ]
        .contains(&app.as_str())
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
        "終端",
        "终端",
        "터미널",
    ]
    .iter()
    .any(|a| app.contains(a))
        // Names too short or common to find inside another.
        || ["warp", "hyper", "tabby", "rio"].contains(&app.as_str())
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
        // A fragment stays in the browser. A query or a user part is sent with
        // the address and can carry data out or act on a signed-in site.
        let sent = rest.split('#').next().unwrap_or(rest);
        let host = sent.split(['/', '?']).next().unwrap_or(sent);
        return Ok(
            if !clean || target.contains(' ') || sent.contains('?') || host.contains('@') {
                Risk::Final
            } else {
                Risk::Undo
            },
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn window(app: &str) -> Window {
        Window {
            id: 1,
            pid: 1,
            app: app.into(),
            title: String::new(),
            rect: Default::default(),
            focused: true,
        }
    }

    #[test]
    fn a_short_name_is_not_found_inside_another() {
        for app in ["arc", "zen", "rio", "warp", "line"] {
            let w = window(app);
            assert!(web(&w) || terminal(&w) || sends(&w), "{app}");
        }
        for app in [
            "Archive Manager",
            "zenity",
            "Mario",
            "Warpinator",
            "Timeline",
        ] {
            let w = window(app);
            assert!(!web(&w) && !terminal(&w) && !sends(&w), "{app}");
        }
    }

    #[test]
    fn an_address_that_carries_something_with_it_is_asked_about() {
        let apps = ["notes".to_string()];
        for (target, risk) in [
            ("https://hanzo.ai/docs#a?b", Ok(Risk::Undo)),
            ("https://bank.com@evil.example/", Ok(Risk::Final)),
            ("HTTPS://x.y/?q=1", Ok(Risk::Final)),
            ("https://x.y/a b", Ok(Risk::Final)),
            ("https://\u{0445}.com/", Ok(Risk::Final)),
            ("notes", Ok(Risk::Undo)),
        ] {
            assert_eq!(open(target, &apps), risk, "{target}");
        }
        assert!(open("Notes", &apps).is_err());
        assert!(open("notes --new", &apps).is_err());
    }
}
