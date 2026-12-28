//! Naming terminals, saying what they do, and answering them.

use super::rules::keys;
use super::{Plan, Thought};
use crate::guard::{self, words, Kind};
use crate::{Act, Source, State, Terminal};

/// The acts that give a waiting terminal `answer`: `yes`, `no`, `always` or free
/// text. `None` when the question offers no such answer.
pub fn reply(terminal: &Terminal, answer: &str) -> Option<Vec<Act>> {
    let prompt = guard::question(terminal.question.as_deref()?);
    let reach = Act::Reach {
        element: terminal.element,
    };
    let said = answer.trim().to_ascii_lowercase();
    let yes = matches!(said.as_str(), "yes" | "y" | "allow" | "approve");
    let no = matches!(said.as_str(), "no" | "n" | "deny" | "reject");
    match prompt.kind {
        Kind::Menu(choices) => {
            if no {
                return Some(vec![reach, keys(&["escape"])]);
            }
            let want = choices.iter().position(|c| {
                let l = c.label.to_ascii_lowercase();
                if yes {
                    guard::once(&c.label)
                } else if said == "always" {
                    l.starts_with("yes")
                        && (l.contains("don't ask")
                            || l.contains("always")
                            || l.contains("session"))
                } else {
                    l == said
                }
            })?;
            let at = choices.iter().position(|c| c.cursor)?;
            let step = if want > at { "down" } else { "up" };
            let mut acts = vec![reach];
            acts.extend((0..want.abs_diff(at)).map(|_| keys(&[step])));
            acts.push(keys(&["enter"]));
            Some(acts)
        }
        Kind::YesNo => {
            let text = if yes {
                "y"
            } else if no {
                "n"
            } else {
                return None;
            };
            Some(vec![
                reach,
                Act::Type { text: text.into() },
                keys(&["enter"]),
            ])
        }
        Kind::Open => (!said.is_empty()).then(|| {
            vec![
                reach,
                Act::Type {
                    text: answer.trim().into(),
                },
                keys(&["enter"]),
            ]
        }),
    }
}

pub(super) fn name_of(i: usize, t: &Terminal) -> String {
    let place = t
        .cwd
        .as_deref()
        .and_then(|c| c.rsplit('/').find(|p| !p.is_empty()))
        .map(|p| format!(" in {p}"))
        .unwrap_or_default();
    format!("terminal {} ({}{place})", i + 1, t.program)
}

fn doing(i: usize, t: &Terminal) -> String {
    let state = match t.state {
        State::Working => "working",
        State::Asking => "waiting for an answer",
        State::Failed => "failed",
        State::Idle => "idle",
    };
    let last = t
        .question
        .as_deref()
        .unwrap_or(&t.tail)
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let last: String = last.chars().take(120).collect();
    let name = name_of(i, t);
    if last.is_empty() {
        format!("{name}: {state}")
    } else {
        format!("{name}: {state} | {last}")
    }
}

pub(super) fn status(found: Vec<(usize, &Terminal)>) -> Thought {
    Thought::Say(if found.is_empty() {
        "No terminal matches.".into()
    } else {
        found
            .iter()
            .map(|(i, t)| doing(*i, t))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn number(word: &str) -> Option<usize> {
    const NAMES: &[&str] = &[
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ];
    word.parse()
        .ok()
        .or_else(|| NAMES.iter().position(|n| *n == word).map(|i| i + 1))
}

/// The terminals `text` names, by number, program, directory or what they show.
pub(super) fn terminals<'a>(text: &str, all: &'a [Terminal]) -> Vec<(usize, &'a Terminal)> {
    const FILLER: &[&str] = &[
        "the", "my", "a", "that", "this", "tab", "terminal", "window", "session", "question",
        "prompt", "agent", "in", "on",
    ];
    let mut wanted = words(text);
    wanted.retain(|w| !FILLER.contains(&w.as_str()));
    let numbered: Vec<(usize, &Terminal)> = all.iter().enumerate().collect();
    if let Some(n) = wanted.iter().find_map(|w| number(w)) {
        return numbered.into_iter().filter(|(i, _)| i + 1 == n).collect();
    }
    if wanted.is_empty() {
        return numbered;
    }
    let has = |t: &Terminal, deep: bool| {
        let mut hay = words(&t.program);
        hay.extend(words(t.cwd.as_deref().unwrap_or("")));
        if deep {
            hay.extend(words(t.question.as_deref().unwrap_or("")));
            hay.extend(words(&t.tail));
        }
        wanted.iter().all(|w| hay.contains(w))
    };
    let near: Vec<(usize, &Terminal)> = numbered
        .iter()
        .copied()
        .filter(|(_, t)| has(t, false))
        .collect();
    if near.is_empty() {
        numbered.into_iter().filter(|(_, t)| has(t, true)).collect()
    } else {
        near
    }
}

/// One terminal, or what to put to the person.
pub(super) fn one<'a>(
    text: &str,
    found: Vec<(usize, &'a Terminal)>,
) -> Result<(usize, &'a Terminal), Box<Thought>> {
    match found.as_slice() {
        [only] => Ok(*only),
        [] => Err(Box::new(Thought::Say(format!(
            "No terminal matches \"{text}\"."
        )))),
        many => Err(Box::new(Thought::Ask(format!(
            "Which one? {}",
            many.iter()
                .map(|(i, t)| name_of(*i, t))
                .collect::<Vec<_>>()
                .join(", ")
        )))),
    }
}

pub(super) fn into(i: usize, t: &Terminal, acts: Vec<Act>, why: String) -> Thought {
    Thought::Act(Plan {
        acts,
        target: name_of(i, t),
        terminal: Some(t.element),
        why,
        source: Source::Rule,
    })
}

pub(super) fn typed(i: usize, t: &Terminal, text: &str, enter: bool) -> Thought {
    let mut acts = vec![
        Act::Reach { element: t.element },
        Act::Type { text: text.into() },
    ];
    if enter {
        acts.push(keys(&["enter"]));
    }
    into(
        i,
        t,
        acts,
        format!("Type \"{text}\" into {}.", name_of(i, t)),
    )
}
