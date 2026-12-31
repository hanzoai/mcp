//! Naming terminals, saying what they do, and answering them.

use super::lang;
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
    let said = lang::plain(answer);
    let yes = lang::is("w.yes", &said);
    let no = lang::is("w.no", &said);
    let always = lang::is("w.always", &said);
    match prompt.kind {
        Kind::Menu(choices) => {
            if no {
                return Some(vec![reach, keys(&["escape"])]);
            }
            let want = choices.iter().position(|c| {
                let l = c.label.to_ascii_lowercase();
                if yes {
                    guard::once(&c.label)
                } else if always {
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

/// That the work in a terminal is over, and the request that goes there, in
/// one language.
pub(super) fn news(lang: usize, i: usize, t: &Terminal) -> (String, String) {
    let place = (t.cwd.as_deref()).and_then(|c| c.rsplit('/').find(|p| !p.is_empty()));
    let name = match place {
        Some(place) => format!("{} ({place})", t.program),
        None => t.program.clone(),
    };
    let key = match t.state {
        State::Asking => "m.asks",
        State::Failed => "m.failed",
        _ => "m.ended",
    };
    let at = (i + 1).to_string();
    (
        lang::say(lang, key, &[("x", &name)]),
        lang::say(lang, "m.goto", &[("n", &at)]),
    )
}

fn doing(i: usize, t: &Terminal) -> String {
    let state = match t.state {
        State::Working => "working".into(),
        State::Asking => "waiting for an answer".into(),
        State::Waiting => t.limit.map_or_else(|| "waiting".into(), |l| l.to_string()),
        State::Failed => "failed".into(),
        State::Idle => "idle".to_string(),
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

/// The terminals `text` names, by number, program, directory or what they show.
pub(super) fn terminals<'a>(text: &str, all: &'a [Terminal]) -> Vec<(usize, &'a Terminal)> {
    // An unspaced script writes the number against the word for a terminal.
    let mut text = lang::folded(text);
    for word in lang::all("w.terminal").filter(|w| !w.is_ascii()) {
        text = text.replace(word, " ");
    }
    let mut wanted = words(&text);
    wanted.retain(|w| !lang::is("w.fill", w));
    let numbered: Vec<(usize, &Terminal)> = all.iter().enumerate().collect();
    if let Some(n) = wanted
        .iter()
        .find_map(|w| lang::number(w).and_then(|n| usize::try_from(n).ok()))
    {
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
