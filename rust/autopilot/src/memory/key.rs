//! The question a habit is filed under. Two questions share a key only when
//! answering one is the same decision as answering the other: the command's
//! words and flags stay, the class of each path stays, the incidentals go.

use crate::terminals::{secret_ask, typed};
use regex::Regex;
use std::sync::LazyLock;

/// Text that hides part of what is being approved.
static CUT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"…|\+\s*\d+\s+(more\s+)?lines?\b|\[REDACTED\]").ok());
static OPTION: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\d[.)]\s").ok());
/// A header over the command a dialog asks about.
static HEADER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^(bash|shell|run|execute)( shell)? command\b").ok());
/// An edit of one file, asked about with its diff.
static EDIT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?P<verb>.*\b(make this edit to|create|overwrite|write to))\s+(?P<file>\S+)\?$",
    )
    .ok()
});
static LONG_NUMBER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\d{4,}").ok());

fn matches(re: &LazyLock<Option<Regex>>, text: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(text))
}

/// The class of a path: which part of the machine it reaches.
fn place(path: &str, cwd: &str, home: &str) -> String {
    let glob = if path.contains(['*', '?']) { "*" } else { "" };
    let full = match path
        .strip_prefix('~')
        .or_else(|| path.strip_prefix("$HOME"))
    {
        Some(rest) => format!("{home}{rest}"),
        None => path.to_string(),
    };
    let under = |base: &str| {
        !base.is_empty()
            && full
                .strip_prefix(base)
                .is_some_and(|r| r.is_empty() || r.starts_with('/'))
    };
    let trimmed = full.trim_end_matches(['*', '/']);
    let hidden = full
        .split('/')
        .find(|part| part.len() > 1 && part.starts_with('.') && *part != "..");
    let class = if full.split('/').any(|part| part == "..") {
        "outside"
    } else if trimmed.is_empty() {
        "root"
    } else if !home.is_empty() && trimmed == home {
        "home"
    } else if !full.starts_with('/') || (under(cwd) && cwd != home && cwd != "/") {
        "inside"
    } else if trimmed == "/tmp" || trimmed == "/var/tmp" {
        "all of tmp"
    } else if under("/tmp") || under("/var/tmp") {
        "tmp"
    } else if under(home) {
        "home/"
    } else {
        "system"
    };
    // Which system directory or dot directory is the point of the command.
    let which = match class {
        "system" => full.split('/').find(|part| !part.is_empty()),
        _ => hidden,
    };
    match which {
        Some(which) => format!("<{class} {which}{glob}>"),
        None => format!("<{class}{glob}>"),
    }
}

fn word(word: &str, verb: &str, cwd: &str, home: &str) -> String {
    let bare = word.trim_matches(['"', '\'', '`', ',', ';', ':', '(', ')', '?']);
    if bare.is_empty() {
        return word.to_string();
    }
    let put = |with: &str| word.replacen(bare, with, 1);
    if let Some((scheme, rest)) = bare.split_once("://") {
        let host = rest.split('/').next().unwrap_or(rest);
        return put(&format!("<url {scheme} {host}>"));
    }
    if let Some((flag, value)) = bare.split_once('=') {
        if value.starts_with(['/', '~', '.']) {
            return put(&format!("{flag}={}", place(value, cwd, home)));
        }
    }
    let hex = bare.len() >= 7
        && bare.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        && bare.chars().any(|c| c.is_ascii_digit());
    if hex && !bare.starts_with('-') && !bare.chars().all(|c| c.is_ascii_digit()) {
        return put("<hash>");
    }
    // A name with a slash may be a branch or a repository: those stay, since
    // pushing to one is not pushing to another.
    let file = bare
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains('.'));
    if bare.starts_with(['/', '~', '.'])
        || bare.starts_with("$HOME")
        || (bare.contains('/') && file)
    {
        return put(&place(bare, cwd, home));
    }
    // A mode or an owner is the point of the command, not an incidental.
    if matches!(verb, "chmod" | "chown" | "umask") || bare.starts_with('-') {
        return word.to_string();
    }
    let amount = bare.trim_end_matches(['s', 'm', 'h', 'k', '%']);
    if amount.contains(|c: char| c.is_ascii_digit())
        && amount.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return put("<n>");
    }
    match LONG_NUMBER.as_ref() {
        Some(re) => re.replace_all(word, "<n>").into_owned(),
        None => word.to_string(),
    }
}

fn normal(line: &str, cwd: &str, home: &str) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let verb = words
        .iter()
        .find(|w| !matches!(**w, "$" | "sudo"))
        .copied()
        .unwrap_or_default();
    words
        .iter()
        .map(|w| word(w, verb, cwd, home))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A line that describes a command and is not part of it.
fn prose(line: &str) -> bool {
    line.starts_with(char::is_uppercase)
        && line.contains(' ')
        && !line.contains(['|', '&', ';', '>', '<', '$', '=', '/', '`'])
        && !line.split_whitespace().any(|w| w.starts_with('-'))
}

/// The command a question is about, where it shows one.
fn command<'a>(lines: &[&'a str], options: usize) -> Vec<&'a str> {
    let body = &lines[..options];
    if let Some(at) = body.iter().rposition(|l| l.starts_with("$ ")) {
        return body[at..]
            .iter()
            .copied()
            .take_while(|l| !l.ends_with('?'))
            .collect();
    }
    if let Some(at) = body.iter().rposition(|l| matches(&HEADER, l)) {
        let mut found: Vec<&str> = body[at + 1..]
            .iter()
            .copied()
            .take_while(|l| !l.ends_with('?'))
            .collect();
        if found.len() > 1 && found.last().is_some_and(|l| prose(l)) {
            found.pop();
        }
        return found;
    }
    // A shell prompt above a y/n or a password line: what the person typed.
    body.iter()
        .rev()
        .find_map(|l| typed(l).filter(|c| !c.is_empty()))
        .into_iter()
        .collect()
}

/// The key for a question, or `None` when nothing may be learned from it: it
/// asks for a secret, or part of what it asks about is not shown.
pub(crate) fn key(question: &str, cwd: &str, home: &str) -> Option<String> {
    let lines: Vec<&str> = question
        .lines()
        .map(|l| {
            l.trim()
                .trim_start_matches(['❯', '›', '>', '●', '▶', '→', ' '])
        })
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() || secret_ask(question) || matches(&CUT, question) {
        return None;
    }
    let options = lines
        .iter()
        .position(|l| matches(&OPTION, l))
        .unwrap_or(lines.len());
    let asked = lines[..options]
        .iter()
        .rev()
        .find(|l| l.contains('?'))
        .copied();
    let sentence = asked.or_else(|| lines[..options].last().copied());
    let command = command(&lines, options);
    let edit = sentence.and_then(|s| EDIT.as_ref()?.captures(s));

    let mut key: Vec<String> = Vec::new();
    if !command.is_empty() {
        key.extend(command.iter().map(|l| normal(l, cwd, home)));
        key.extend(
            sentence
                .filter(|s| !command.iter().any(|c| s.ends_with(c)))
                .map(|s| normal(s, cwd, home)),
        );
    } else if let Some(edit) = edit {
        let file = &edit["file"];
        let kind = file.rsplit_once('.').map_or("", |(_, ext)| ext);
        key.push(format!(
            "{} {} {kind}",
            &edit["verb"],
            place(file, cwd, home)
        ));
    } else {
        key.extend(lines[..options].iter().map(|l| normal(l, cwd, home)));
    }
    // An option keeps its number: the answer is that number.
    key.extend(lines[options..].iter().map(|l| match l.split_once(' ') {
        Some((number, label)) if matches(&OPTION, l) => {
            format!("{number} {}", normal(label, cwd, home))
        }
        _ => normal(l, cwd, home),
    }));
    Some(key.join("\n"))
}
