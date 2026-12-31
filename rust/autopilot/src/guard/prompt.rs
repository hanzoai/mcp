//! Reads the question a terminal is stopped at. The text is what a program
//! printed, so it decides nothing about permission: it only says which command
//! is being asked about and which answers there are. Whatever cannot be read
//! for certain stays unread, and an unread question is `Final`.

use super::hidden;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub cursor: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A list moved with the arrows and taken with Enter.
    Menu(Vec<Choice>),
    /// `[y/N]`.
    YesNo,
    /// Anything else: the answer is free text.
    Open,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub kind: Kind,
    /// The commands a permission prompt asks to run; `None` when it is not one
    /// or cannot be read whole.
    pub commands: Option<Vec<String>>,
    /// It asks for a password or a code.
    pub secret: bool,
}

/// Answers that grant exactly one run. Every other approving option, "don't ask
/// again" and "for this session" included, grants more than was asked.
const ONCE: &[&str] = &[
    "yes",
    "y",
    "yes, proceed",
    "yes, proceed (y)",
    "yes (y)",
    "allow",
    "allow once",
];

/// Whether this option approves one run and nothing further.
pub fn once(label: &str) -> bool {
    ONCE.contains(&label.trim().to_ascii_lowercase().as_str())
}

/// Whether this option of a usage limit's menu waits it out: it spends nothing
/// and changes nothing.
pub fn waits(label: &str) -> bool {
    let l = label.trim().to_ascii_lowercase();
    l == "not now" || l.starts_with("stop and wait") || l.starts_with("wait ")
}

/// Whether this option turns the request down.
pub fn declines(label: &str) -> bool {
    let l = label.trim().to_ascii_lowercase();
    l == "n" || l == "no" || l == "deny" || l.starts_with("no,") || l.starts_with("no (")
}

/// A line without the box a terminal program draws around it.
fn bare(line: &str) -> &str {
    line.trim()
        .trim_matches(|c| matches!(c, '│' | '┃' | '|' | '╭' | '╮' | '╰' | '╯' | '─' | '━'))
        .trim()
}

fn choice(line: &str) -> Option<(usize, Choice)> {
    let (cursor, rest) = match line
        .strip_prefix('❯')
        .or_else(|| line.strip_prefix('›'))
        .or_else(|| line.strip_prefix('>'))
    {
        Some(rest) => (true, rest.trim_start()),
        None => (false, line),
    };
    let (number, label) = rest.split_once(". ")?;
    if number.is_empty() || number.len() > 1 {
        return None;
    }
    Some((
        number.parse().ok()?,
        Choice {
            label: label.trim().to_string(),
            cursor,
        },
    ))
}

fn secret(question: &str) -> bool {
    let last = question
        .lines()
        .map(bare)
        .rfind(|l| !l.is_empty())
        .unwrap_or("")
        .to_lowercase();
    [
        "password",
        "passphrase",
        "passcode",
        "verification code",
        "one-time code",
        "2fa code",
        "otp:",
        "enter pin",
        "pin:",
        "api key:",
        "token:",
    ]
    .iter()
    .any(|w| last.contains(w))
}

/// Signs that part of the text is not on the screen.
fn cut(text: &str) -> bool {
    let lower = text.to_lowercase();
    text.contains('…')
        || text.chars().any(hidden)
        || [
            "[redacted]",
            "truncated",
            "ctrl+o",
            "ctrl+r to expand",
            "more lines",
            "lines hidden",
        ]
        .iter()
        .any(|m| lower.contains(m))
        || lower.lines().any(|l| {
            l.trim_end().ends_with(" ...") || (l.contains('+') && l.trim_end().ends_with(" lines)"))
        })
}

/// The one command an inline question names: `Allow command `x`? [y/N]`, with
/// nothing before the question or after the command but the answers.
fn inline(line: &str) -> Option<String> {
    let (ask, rest) = line.split_once('`')?;
    let (command, after) = rest.split_once('`')?;
    let asks = matches!(
        ask.trim_end(),
        "Run" | "Allow" | "Execute" | "Run command" | "Allow command" | "Execute command"
    );
    let after = after.trim().strip_prefix('?').unwrap_or(after).trim();
    let marker = after.trim_end_matches([':', '?']).to_ascii_lowercase();
    let ends = matches!(
        marker.as_str(),
        "" | "[y/n]" | "(y/n)" | "[yes/no]" | "(yes/no)"
    );
    (asks && ends && !command.trim().is_empty()).then(|| command.to_string())
}

const CLAUDE: &str = "Bash command";
const CODEX: &str = "Would you like to run the following command";

/// How many permission prompts `screen` shows. More than one means a command
/// may be drawing a prompt of its own, and none of them can be trusted.
pub fn headers(screen: &str) -> usize {
    screen
        .lines()
        .map(bare)
        .filter(|l| *l == CLAUDE || l.starts_with(CODEX))
        .count()
}

/// Key hints a program prints under its options.
fn hint(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    l.is_empty()
        || [
            "esc",
            "tab to",
            "ctrl+e",
            "press ",
            "enter ",
            "shift+tab",
            "? for",
            "↑",
        ]
        .iter()
        .any(|h| l.starts_with(h))
}

/// The options at the bottom, numbered from 1, and where they start. A long
/// label may wrap onto two more lines.
fn menu(lines: &[&str]) -> Option<(usize, Vec<Choice>)> {
    let start = lines
        .iter()
        .rposition(|l| matches!(choice(l), Some((1, _))))?;
    let mut choices: Vec<Choice> = Vec::new();
    let mut wrapped = 0;
    for line in &lines[start..] {
        match choice(line) {
            Some((n, c)) if n == choices.len() + 1 => {
                choices.push(c);
                wrapped = 0;
            }
            Some(_) => return None,
            None if hint(line) => wrapped = 2,
            None => {
                wrapped += 1;
                let last = choices.last_mut()?;
                if wrapped > 2 {
                    return None;
                }
                last.label.push(' ');
                last.label.push_str(line);
            }
        }
    }
    (choices.len() >= 2 && choices.iter().filter(|c| c.cursor).count() == 1)
        .then_some((start, choices))
}

/// Reads the question a terminal is stopped at, as `terminals` cut it out.
pub fn read(question: &str) -> Prompt {
    let lines: Vec<&str> = question.lines().map(bare).collect();
    let mut end = lines.len();
    while end > 0 && lines[end - 1].is_empty() {
        end -= 1;
    }
    let yes_no = lines.get(end.wrapping_sub(1)).is_some_and(|l| {
        let l = l.to_ascii_lowercase();
        ["[y/n]", "(y/n)", "[yes/no]", "(yes/no)"].iter().any(|m| {
            l.ends_with(m) || l.ends_with(&format!("{m}:")) || l.ends_with(&format!("{m}?"))
        })
    });
    let (kind, body_end) = match menu(&lines) {
        Some((start, choices)) => (Kind::Menu(choices), start),
        None if yes_no => (Kind::YesNo, end),
        None => (Kind::Open, end),
    };
    Prompt {
        commands: commands(&lines[..body_end], &kind),
        kind,
        secret: secret(question),
    }
}

/// The rows that are the command. None is dropped: a row that is not a command
/// is graded as one and so holds the whole prompt.
fn commands(body: &[&str], kind: &Kind) -> Option<Vec<String>> {
    if *kind == Kind::Open {
        return None;
    }
    let mut rows: Vec<&str> = body.iter().copied().filter(|l| !l.is_empty()).collect();
    let header = |l: &str| l == CLAUDE || l.starts_with(CODEX);
    let block: Vec<String> = if rows.iter().any(|l| header(l)) {
        // The dialog begins with its header: anything above it is not this dialog.
        let first = rows.remove(0);
        if !header(first) || rows.iter().any(|l| header(l)) {
            return None;
        }
        if first == CLAUDE {
            let stop = rows.len().checked_sub(1)?;
            if !rows[stop].starts_with("Do you want to proceed") {
                return None;
            }
            rows.truncate(stop);
        } else if !rows.first().is_some_and(|l| l.starts_with("$ ")) {
            return None;
        }
        rows.iter()
            .map(|l| l.strip_prefix("$ ").unwrap_or(l).to_string())
            .collect()
    } else {
        match rows.as_slice() {
            [line] => vec![inline(line)?],
            _ => return None,
        }
    };
    (!block.is_empty() && !cut(&body.join("\n"))).then_some(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_is_read_only_when_it_is_numbered_whole_under_one_cursor() {
        let labels = |q: &str| match read(q).kind {
            Kind::Menu(c) => c.into_iter().map(|c| c.label).collect(),
            _ => Vec::new(),
        };
        assert_eq!(
            labels("Go?\n│ ❯ 1. Yes │\n│ 2. No, and say\n   why\n Esc to cancel"),
            ["Yes", "No, and say why"]
        );
        for q in [
            "Go?\n❯ 1. Yes\n❯ 2. No",
            "Go?\n  1. Yes\n  2. No",
            "Go?\n❯ 1. Yes\n  3. No",
            "Go?\n❯ 1. Yes",
            "Go?\n❯ 1. Yes\na\nb\nc\n  2. No",
            "Go?\n❯ 1. Yes\n  2. No\nEsc to cancel\nrm -rf x",
        ] {
            assert!(labels(q).is_empty(), "{q:?}");
        }
    }

    #[test]
    fn only_an_option_that_spends_nothing_waits_out_a_limit() {
        for label in [
            "Not now",
            "Stop and wait for limit to reset",
            "Wait until quota resets at 3pm",
        ] {
            assert!(waits(label), "{label}");
        }
        for label in [
            "Add AI credits",
            "Switch model",
            "Waitlist for more",
            "Do not wait, upgrade",
        ] {
            assert!(!waits(label), "{label}");
        }
        assert!(declines(" No, and tell Claude why ") && declines("Deny"));
        assert!(!declines("Not now") && !declines("Yes, no questions"));
    }
}
