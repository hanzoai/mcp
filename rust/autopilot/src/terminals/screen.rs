//! What a terminal's screen says: the question it is stopped at, whether it is
//! busy, which agent drew it, the prompt it ends on. Pure text in, facts out.

use chrono::{DateTime, TimeZone, Timelike};
use regex::Regex;
use std::sync::LazyLock;

/// One coding agent: how its process is named and what its screen shows.
/// A new agent is one entry.
pub(crate) struct Agent {
    pub name: &'static str,
    /// Basenames of its executable or script.
    pub bins: &'static [&'static str],
    /// Text only its own frame draws, looked for in the bottom lines.
    pub signs: &'static [&'static str],
    /// Text shown only while it is busy.
    pub busy: &'static [&'static str],
    /// Text shown when its last turn ended in an error.
    pub failed: &'static [&'static str],
    /// Glyphs it puts at the start of the tab title.
    pub title: &'static [char],
}

pub(crate) const AGENTS: &[Agent] = &[
    Agent {
        name: "claude",
        bins: &["claude"],
        signs: &["⏵⏵", "⏸ plan mode", "shift+tab to cycle", "Claude Code"],
        busy: &["esc to interrupt"],
        failed: &["API Error", "⎿  Error:"],
        title: &['✳', '✻', '◐', '◓', '◑', '◒'],
    },
    Agent {
        name: "codex",
        bins: &["codex"],
        signs: &["Ask Codex", "OpenAI Codex", "% context left"],
        busy: &["esc to interrupt"],
        failed: &["■ ", "stream disconnected"],
        title: &[],
    },
    Agent {
        name: "agy",
        bins: &["agy"],
        signs: &[
            "esc to cancel",
            "Antigravity",
            "ctrl+b to send a long task",
            "Add AI credits",
        ],
        busy: &["esc to cancel", "Running command..."],
        failed: &["⚠ Error", "Agent execution terminated"],
        title: &[],
    },
    Agent {
        name: "gemini",
        bins: &["gemini"],
        signs: &["GEMINI.md", "Type your message or @path"],
        busy: &["esc to cancel"],
        failed: &["✕ "],
        title: &['✦'],
    },
    Agent {
        name: "aider",
        bins: &["aider"],
        signs: &["Aider v", "/help for help"],
        busy: &["Waiting for "],
        failed: &["litellm."],
        title: &[],
    },
    Agent {
        name: "opencode",
        bins: &["opencode"],
        signs: &["opencode v", "tab agents"],
        busy: &["esc interrupt"],
        failed: &[],
        title: &[],
    },
    Agent {
        name: "dev",
        bins: &["dev"],
        signs: &["Hanzo Dev"],
        busy: &["esc to interrupt"],
        failed: &["■ ", "stream disconnected"],
        title: &[],
    },
    Agent {
        name: "cursor-agent",
        bins: &["cursor-agent"],
        signs: &["Cursor Agent"],
        busy: &["ctrl+c to stop"],
        failed: &[],
        title: &[],
    },
];

/// Programs that run a script named by their first argument.
const HOSTS: &[&str] = &["node", "bun", "deno", "python", "python3", "sh", "bash"];

/// The agent a command line runs: the program itself, or the script a runtime
/// was handed by path. A bare word after a program is only a word: `bun dev`.
pub(crate) fn running(args: &[String]) -> Option<&'static Agent> {
    let first = args.first()?;
    if let Some(found) = agent(first) {
        return Some(found);
    }
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let script = args.get(1)?;
    (HOSTS.contains(&base) && script.contains('/'))
        .then(|| agent(script))
        .flatten()
}

pub(crate) fn agent(name: &str) -> Option<&'static Agent> {
    let stem = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = stem
        .split_once(".js")
        .or_else(|| stem.split_once(".exe"))
        .map_or(stem, |s| s.0);
    AGENTS.iter().find(|a| a.bins.contains(&stem))
}

/// A question a terminal is stopped at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Question {
    /// All of it is on the screen.
    Whole(String),
    /// Part of it is not: its top scrolled off, or something inside it looks
    /// like its edge. There is no text, so nothing can be judged from part.
    Cut,
}

/// When a screen says its usage limit lifts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reset {
    /// A time of day, and whether it was called tomorrow.
    At {
        hour: u32,
        minute: u32,
        tomorrow: bool,
    },
    /// So many seconds from now.
    In(u64),
    /// Not said in a form that is read.
    Unsaid,
}

impl Reset {
    /// Unix seconds it lifts, settled at `seen`, the first sighting. A time of
    /// day already past is tomorrow's. One called "tomorrow" is the next
    /// day's, unless first seen in the hour after midnight with that time still
    /// ahead: it was said before midnight and means today.
    pub(crate) fn until<Z: TimeZone>(self, seen: DateTime<Z>) -> Option<u64> {
        let at = match self {
            Reset::Unsaid => return None,
            Reset::In(seconds) => {
                return u64::try_from(seen.timestamp()).ok()?.checked_add(seconds)
            }
            Reset::At {
                hour,
                minute,
                tomorrow,
            } => {
                let zone = seen.timezone();
                let on = |day: chrono::NaiveDate| {
                    zone.from_local_datetime(&day.and_hms_opt(hour, minute, 0)?)
                        .earliest()
                };
                let day = seen.date_naive();
                let today = on(day)?;
                let next = if tomorrow {
                    !(seen.hour() == 0 && today > seen)
                } else {
                    today <= seen
                };
                if next {
                    on(day.succ_opt()?)?
                } else {
                    today
                }
            }
        };
        u64::try_from(at.timestamp()).ok()
    }
}

/// The facts read from one screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Screen {
    /// A question with its options, waiting for an answer.
    pub question: Option<Question>,
    /// The agent says its usage limit is reached.
    pub limit: Option<Reset>,
    /// A spinner or an interrupt hint is on screen.
    pub busy: bool,
    /// The one agent whose frame is visible.
    pub agent: Option<&'static str>,
    /// The visible agent reports an error.
    pub broken: bool,
    /// The screen ends at a shell prompt, with this directory if it shows one.
    pub prompt: Option<Option<String>>,
    /// The command before that prompt printed a failure.
    pub failed: bool,
}

static OPTION: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*(?P<sel>[❯›>●▶→]\s*)?(?P<n>\d)[.)]\s+\S").ok());
static YES_NO: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(\[y/n\]|\(y/n\)|\(yes/no(/\[fingerprint\])?\)|\[yes/no\]|press (enter|return|any key) to continue\.*)\s*[?:]?\s*$").ok()
});
static SECRET_ASK: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(\bpassword|\bpassphrase|verification code|\bpin\b|one-time code)[^:\n]{0,80}:\s*$",
    )
    .ok()
});
static ASKS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(do you want|would you like|shall i|should i|want me to|allow)\b").ok()
});
static SPINNER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*([\x{2800}-\x{28FF}]\s|[✻✽✶✢·*]\s+\S+(…|\.\.\.)\s*\()").ok()
});
static PROMPT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:\([^)]*\)\s*)?(?:",
        r"[\w.\-]+@[\w.\-]+[: ](?P<a>[~/][^\s$#%]*)?\s?[$#%]",
        r"|\[[\w.\-]+@[\w.\-]+ (?P<b>[^\]]+)\][$#]",
        r"|(?P<c>[~/][^\s$#%❯>]*)\s*[$#%❯>]",
        r"|➜\s+(?P<d>\S+)(?:\s+git:\([^)]*\))?(?:\s+✗)?",
        r"|[❯$%#]",
        r")(?P<rest>\s.*)?$"
    ))
    .ok()
});
static FAILURE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^(error(\[\w+\])?:|FAIL\b|--- FAIL|fatal:|panic:|Traceback \(|npm ERR!|make: \*\*\*|E: )",
        r"|command not found|test result: FAILED|exit status [1-9]|: No such file or directory",
        r"|: Permission denied|Connection (refused|timed out)"
    ))
    .ok()
});

static LIMIT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)you(?:'|’| ha)ve (?:hit|reached) your [^.\n]{0,40}?(?:limit|quota)",
        r"|(?:quota|usage|session|weekly|\d+-hour) (?:limit )?reached"
    ))
    .ok()
});
static RESET_AT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:resets?|try again)\s+(?:at\s+)?(?:(?P<day>tomorrow)\s+)?(?:at\s+)?",
        r"(?P<h>\d{1,2})(?::(?P<m>\d\d))?(?:\s*(?P<half>[ap])\.?m\b)?"
    ))
    .ok()
});
static RESET_IN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:resets?|try again|reset after)\s+(?:(?:in|after)\s+)?",
        r"(?P<span>(?:\d+\s*[dhms][a-z]*[\s,]*(?:and\s+)?)+)"
    ))
    .ok()
});
static SPAN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(?P<n>\d+)\s*(?P<unit>[dhms])").ok());

fn matches(re: &LazyLock<Option<Regex>>, text: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(text))
}

/// The line without the box a dialog draws around it.
fn inner(line: &str) -> &str {
    line.trim()
        .trim_start_matches(['│', '┃', '║'])
        .trim_end_matches(['│', '┃', '║'])
        .trim()
}

/// A horizontal rule or the top of a box.
fn rule(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('╭')
        || t.starts_with('┌')
        || t.chars().filter(|&c| c == '─' || c == '━').count() >= 10
}

/// The top of a dialog is drawn from the left edge. A rule set further in is
/// part of what the dialog shows.
fn edge(line: &str) -> bool {
    let indent = line.len() - line.trim_start().len();
    rule(line) && indent <= 1 && !line.trim_start().starts_with(['│', '┃', '║'])
}

/// How many lines open a permission dialog that names a command.
fn header_count(lines: &[&str]) -> usize {
    lines
        .iter()
        .map(|l| inner(l))
        .filter(|t| *t == "Bash command" || t.starts_with("Would you like to run the following"))
        .count()
}

/// The shell command typed after a prompt, if this line is a prompt.
pub(crate) fn typed(line: &str) -> Option<&str> {
    let c = PROMPT.as_ref()?.captures(line.trim_end())?;
    Some(c.name("rest").map_or("", |m| m.as_str()).trim())
}

/// Whether the question asks for something secret.
pub(crate) fn secret_ask(question: &str) -> bool {
    question
        .lines()
        .last()
        .is_some_and(|l| matches(&SECRET_ASK, l))
}

fn options(lines: &[&str]) -> Option<Question> {
    let re = OPTION.as_ref()?;
    let parsed: Vec<Option<(u32, bool)>> = lines
        .iter()
        .map(|l| {
            let c = re.captures(inner(l))?;
            Some((c.name("n")?.as_str().parse().ok()?, c.name("sel").is_some()))
        })
        .collect();
    // The last list on screen that counts up from 1 and has a selector.
    let first = (0..lines.len())
        .rev()
        .find(|&i| matches!(parsed[i], Some((1, _))))?;
    let (mut next, mut selected, mut last) = (1, false, first);
    for (i, p) in parsed.iter().enumerate().skip(first) {
        if let Some((n, sel)) = p {
            if *n != next {
                break;
            }
            next += 1;
            selected |= sel;
            last = i;
        } else if i > last + 3 {
            break;
        }
    }
    // A live dialog sits at the bottom; anything long after it is history.
    let after = lines[last + 1..]
        .iter()
        .filter(|l| !inner(l).is_empty())
        .count();
    if next < 3 || !selected || after > 5 {
        return None;
    }
    // Walk up to where the dialog begins: its edge, or the transcript line
    // above it. Both start at the left margin; text inside a dialog is set in,
    // so nothing it says bounds it. The top of what was read is neither: a
    // long dialog may have begun above it.
    let (mut start, mut bounded, mut broken) = (first, false, false);
    while start > 0 {
        let above = lines[start - 1];
        if edge(above) || above.starts_with("⏺ ") || above.starts_with("• ") {
            bounded = true;
            break;
        }
        // Antigravity draws the call it asks about as the bullet that opens.
        if above.starts_with("● ") {
            (start, bounded) = (start - 1, true);
            break;
        }
        broken |= rule(above);
        start -= 1;
    }
    // A second dialog opening above means one of them was drawn by the command.
    let twice = header_count(&lines[..first]) > 1;
    let end = (last + 1..lines.len())
        .take_while(|&i| !inner(lines[i]).is_empty() && !rule(lines[i]))
        .last();
    let block: Vec<&str> = lines[start..=end.unwrap_or(last)]
        .iter()
        .map(|l| inner(l))
        .filter(|l| !l.is_empty())
        .collect();
    if !block.iter().any(|l| l.ends_with('?') || matches(&ASKS, l)) {
        return None;
    }
    Some(if bounded && !broken && !twice {
        Question::Whole(block.join("\n"))
    } else {
        Question::Cut
    })
}

/// A menu moved with the arrows and taken with Enter, with no numbers. It is
/// told by the key hint under it and the one marked option, and is read into a
/// numbered list, the one form a menu is answered in.
fn arrows(lines: &[&str]) -> Option<Question> {
    let filled: Vec<usize> = (0..lines.len())
        .filter(|&i| !inner(lines[i]).is_empty())
        .collect();
    let hint = filled[filled.len().saturating_sub(4)..]
        .iter()
        .copied()
        .rfind(|&i| {
            let l = lines[i].to_lowercase();
            l.contains('↑') && l.contains('↓') && (l.contains("select") || l.contains("navigate"))
        })?;
    let option = |line: &str| {
        let rest = line.trim_start().strip_prefix(['>', '›', '❯'])?;
        (rest.starts_with(' ') && !rest.trim().is_empty())
            .then(|| line.chars().count() - rest.trim_start().chars().count())
    };
    let marked = (0..hint).rev().find(|&i| option(lines[i]).is_some())?;
    let column = option(lines[marked])?;
    let indent = |line: &str| line.chars().take_while(|c| c.is_whitespace()).count();
    let inside = |i: usize| i == marked || lines[i].is_empty() || indent(lines[i]) >= column;
    let mut start = hint;
    while start > 0 && inside(start - 1) {
        start -= 1;
    }
    if start > marked {
        return None;
    }
    // Each row: how far in it is, its words, whether it carries the mark.
    let rows: Vec<(usize, &str, bool)> = (start..hint)
        .filter(|&i| !inner(lines[i]).is_empty())
        .map(|i| {
            let text = lines[i].trim_start();
            if i == marked {
                (
                    column,
                    text.trim_start_matches(['>', '›', '❯']).trim(),
                    true,
                )
            } else {
                (indent(lines[i]), text, false)
            }
        })
        .collect();
    // An option may have a line of description under it: set further in, or
    // else every second line and longer than the option it describes.
    let deeper = rows.iter().any(|r| r.0 > column);
    let paired = !deeper
        && rows.len() >= 4
        && rows.len() % 2 == 0
        && rows
            .chunks(2)
            .all(|p| p[1].1.chars().count() > p[0].1.chars().count());
    if paired && rows.iter().position(|r| r.2)? % 2 == 1 {
        return Some(Question::Cut);
    }
    let options: Vec<&(usize, &str, bool)> = rows
        .iter()
        .step_by(if paired { 2 } else { 1 })
        .filter(|r| r.0 == column)
        .collect();
    if !(2..=9).contains(&options.len()) || options.iter().filter(|r| r.2).count() != 1 {
        return None;
    }
    let mut block: Vec<String> = lines[..start]
        .iter()
        .rev()
        .filter(|l| !inner(l).is_empty())
        .take_while(|l| !rule(l))
        .take(4)
        .map(|l| inner(l).to_string())
        .collect();
    block.reverse();
    block.extend(options.iter().enumerate().map(|(n, r)| {
        let mark = if r.2 { "❯" } else { " " };
        format!("{mark} {}. {}", n + 1, r.1)
    }));
    Some(Question::Whole(block.join("\n")))
}

/// The reset time said last in `text`.
fn reset(text: &str) -> Reset {
    let at = RESET_AT.as_ref().and_then(|re| {
        let c = re
            .captures_iter(text)
            .filter(|c| c.name("m").is_some() || c.name("half").is_some())
            .last()?;
        let mut hour: u32 = c.name("h")?.as_str().parse().ok()?;
        let minute: u32 = c.name("m").map_or(Some(0), |m| m.as_str().parse().ok())?;
        if let Some(half) = c.name("half") {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = hour % 12
                + if half.as_str().eq_ignore_ascii_case("p") {
                    12
                } else {
                    0
                };
        }
        (hour < 24 && minute < 60).then(|| {
            let found = Reset::At {
                hour,
                minute,
                tomorrow: c.name("day").is_some(),
            };
            (c.get(0).map_or(0, |m| m.start()), found)
        })
    });
    let after = RESET_IN.as_ref().and_then(|re| {
        let c = re.captures_iter(text).last()?;
        let mut seconds = 0u64;
        for part in SPAN.as_ref()?.captures_iter(c.name("span")?.as_str()) {
            let unit = match part.name("unit")?.as_str() {
                "d" | "D" => 86_400,
                "h" | "H" => 3600,
                "m" | "M" => 60,
                _ => 1,
            };
            let n: u64 = part.name("n")?.as_str().parse().ok()?;
            seconds = seconds.saturating_add(n.saturating_mul(unit));
        }
        Some((c.get(0)?.start(), Reset::In(seconds)))
    });
    [at, after]
        .into_iter()
        .flatten()
        .max_by_key(|found| found.0)
        .map_or(Reset::Unsaid, |found| found.1)
}

/// The usage limit the bottom of the screen reports. An agent that has said
/// more since has gone on, and its own sentences about limits are not one.
fn limit(filled: &[&str]) -> Option<Reset> {
    let near = &filled[filled.len().saturating_sub(30)..];
    let said = |l: &&str| l.starts_with("⏺ ") || l.starts_with("• ") || l.starts_with("● ");
    let reports = |l: &&str| !said(l) && matches(&LIMIT, l);
    let first = near.iter().position(reports)?;
    let last = near.iter().rposition(reports)?;
    if near[last + 1..].iter().any(said) {
        return None;
    }
    let text: Vec<&str> = near[first..].iter().map(|l| inner(l)).collect();
    Some(reset(&text.join(" ")))
}

/// A y/n or password prompt on the last line, with the lines that led to it up
/// to the command that was typed.
fn line_prompt(lines: &[&str]) -> Option<Question> {
    let last = lines.iter().rposition(|l| !inner(l).is_empty())?;
    let line = inner(lines[last]);
    let secret = matches(&SECRET_ASK, line);
    if !secret && !matches(&YES_NO, line) {
        return None;
    }
    let mut block = vec![line];
    let mut above = lines[..last].iter().rev().filter(|l| !inner(l).is_empty());
    for l in above.by_ref().take(8) {
        if rule(l) {
            return Some(Question::Cut);
        }
        block.push(inner(l));
        if typed(l).is_some_and(|c| !c.is_empty()) {
            block.reverse();
            return Some(Question::Whole(block.join("\n")));
        }
    }
    // More above than was taken, and no command line to mark the start.
    if above.next().is_some() {
        return Some(Question::Cut);
    }
    block.reverse();
    Some(Question::Whole(block.join("\n")))
}

/// An agent that finished its turn by asking, above its input box.
fn prose(lines: &[&str]) -> Option<String> {
    let input = lines.iter().rposition(|l| {
        let t = inner(l);
        t.starts_with('>') || t.starts_with('›') || t.starts_with('❯')
    })?;
    let said = lines[..input]
        .iter()
        .rev()
        .map(|l| inner(l))
        .find(|l| !l.is_empty() && !rule(l))?;
    (said.ends_with('?') && matches(&ASKS, said)).then(|| said.to_string())
}

/// Read a screen. `text` is the tail of the terminal as it is shown.
pub(crate) fn read(text: &str) -> Screen {
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let recent = &lines[lines.len().saturating_sub(40)..];
    let filled: Vec<&str> = recent
        .iter()
        .copied()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let bottom = filled[filled.len().saturating_sub(10)..].join("\n");

    let prompt = filled.last().filter(|l| typed(l) == Some("")).map(|l| {
        let c = PROMPT.as_ref()?.captures(l)?;
        ["a", "b", "c", "d"]
            .iter()
            .find_map(|g| c.name(g))
            .map(|m| m.as_str().to_string())
    });
    // At a shell prompt, whatever an agent drew above is history.
    let drawn: Vec<&Agent> = if prompt.is_some() {
        Vec::new()
    } else {
        AGENTS
            .iter()
            .filter(|a| a.signs.iter().any(|s| bottom.contains(s)))
            .collect()
    };
    let agent = match drawn.as_slice() {
        [one] => Some(*one),
        _ => None,
    };

    let mut screen = Screen {
        agent: agent.map(|a| a.name),
        prompt,
        ..Screen::default()
    };
    if screen.prompt.is_some() {
        let end = lines.len().saturating_sub(1);
        let from = lines[..end]
            .iter()
            .rposition(|l| typed(l).is_some())
            .unwrap_or(0);
        screen.failed = matches(&FAILURE, &lines[from..end].join("\n"));
        return screen;
    }
    screen.question = options(recent)
        .or_else(|| arrows(recent))
        .or_else(|| line_prompt(recent));
    screen.busy = AGENTS
        .iter()
        .any(|a| a.busy.iter().any(|b| bottom.contains(b)))
        || matches(&SPINNER, &bottom);
    if !screen.busy {
        screen.limit = limit(&filled);
    }
    if screen.question.is_none() && !screen.busy && agent.is_some() {
        screen.question = prose(recent).map(Question::Whole);
    }
    screen.broken = agent.is_some_and(|a| a.failed.iter().any(|f| bottom.contains(f)));
    screen
}
