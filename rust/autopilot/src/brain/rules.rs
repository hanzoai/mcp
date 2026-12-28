//! The requests that need no model.

use super::sum::{pad, sum};
use super::terminal::{into, name_of, one, reply, status, terminals, typed};
use super::{Plan, Screen, Thought};
use crate::guard::{self, words};
use crate::{Act, Element, Source, State};

const VERBS: &[&str] = &[
    "open",
    "launch",
    "close",
    "press",
    "hit",
    "click",
    "tap",
    "type",
    "scroll",
    "switch",
    "go",
    "focus",
    "new",
    "answer",
    "tell",
    "run",
    "select",
    "add",
    "calculate",
    "what",
];

/// Splits a compound request into its parts. Quoted text is never split, and a
/// message for an agent is taken whole.
pub fn split(request: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = request.trim();
    loop {
        let lower = rest.to_ascii_lowercase();
        if lower.starts_with("tell ") || lower.starts_with("answer ") {
            break;
        }
        let mut quote = None;
        let mut cut = None;
        for (i, c) in lower.char_indices() {
            match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                }
                None if c == '"' || c == '“' => quote = Some(if c == '“' { '”' } else { c }),
                None => {
                    let tail = &lower[i..];
                    let sure = [" and then ", ", and then ", ", then ", " then ", "; "]
                        .iter()
                        .find(|s| tail.starts_with(**s));
                    let and = [" and ", ", "].iter().find(|s| {
                        tail.strip_prefix(**s).is_some_and(|after| {
                            after
                                .split_whitespace()
                                .next()
                                .is_some_and(|w| VERBS.contains(&w))
                        })
                    });
                    if let Some(s) = sure.or(and) {
                        cut = Some((i, i + s.len()));
                        break;
                    }
                }
            }
        }
        let Some((end, next)) = cut else {
            break;
        };
        parts.push(rest[..end].trim().to_string());
        rest = rest[next..].trim();
    }
    parts.push(rest.to_string());
    parts.retain(|p| !p.is_empty());
    parts
}

/// The focused window, in words.
pub(super) fn place(screen: &Screen) -> String {
    match &screen.window {
        Some(w) if w.title.is_empty() => w.app.clone(),
        Some(w) => format!("{} ({})", w.app, w.title),
        None => "the screen".into(),
    }
}

fn label(text: &str) -> String {
    let mut t = text
        .trim()
        .trim_end_matches(['.', '…', '?', '!'])
        .trim()
        .trim_matches(['"', '“', '”', '\''])
        .to_lowercase();
    for lead in ["on ", "the "] {
        if let Some(rest) = t.strip_prefix(lead) {
            t = rest.to_string();
        }
    }
    for tail in [" button", " tab", " link", " menu", " field", " app"] {
        if let Some(rest) = t.strip_suffix(tail) {
            t = rest.to_string();
        }
    }
    t.trim().to_string()
}

pub(super) fn usable(e: &&Element) -> bool {
    e.enabled && e.showing && !e.secret && !e.name.trim().is_empty()
}

enum Found<'a> {
    One(&'a Element),
    Many(usize, String),
    None,
}

fn find<'a>(name: &str, elements: &'a [Element]) -> Found<'a> {
    let want = label(name);
    if want.is_empty() {
        return Found::None;
    }
    let exact: Vec<&Element> = elements
        .iter()
        .filter(usable)
        .filter(|e| label(&e.name) == want || e.name.trim().to_lowercase() == want)
        .collect();
    match exact.as_slice() {
        [e] => return Found::One(e),
        [e, ..] => return Found::Many(exact.len(), e.name.clone()),
        [] => {}
    }
    let wanted = words(&want);
    if wanted.is_empty() {
        return Found::None;
    }
    let near: Vec<&Element> = elements
        .iter()
        .filter(usable)
        .filter(|e| {
            let have = words(&e.name);
            wanted.iter().all(|w| have.contains(w))
        })
        .collect();
    match near.as_slice() {
        [e] => Found::One(e),
        _ => Found::None,
    }
}

/// The controls a model should see, the likeliest first.
pub(super) fn rank<'a>(part: &str, elements: &'a [Element]) -> Vec<&'a Element> {
    let wanted = words(part);
    let near = |w: &str| {
        wanted
            .iter()
            .any(|x| w.len() > 2 && (x.contains(w) || w.contains(x.as_str())))
    };
    let mut scored: Vec<(usize, &Element)> = elements
        .iter()
        .filter(usable)
        .map(|e| {
            (
                words(&e.name)
                    .iter()
                    .map(|w| {
                        if wanted.contains(w) {
                            4
                        } else {
                            usize::from(near(w))
                        }
                    })
                    .sum(),
                e,
            )
        })
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, e)| e).collect()
}

/// Whether the request names something that can be seen.
pub(super) fn visible(part: &str) -> bool {
    const SEEN: &[&str] = &[
        "click", "tap", "icon", "image", "picture", "photo", "logo", "button", "red", "green",
        "blue", "yellow", "corner",
    ];
    words(part).iter().any(|w| SEEN.contains(&w.as_str()))
}

fn act(screen: &Screen, acts: Vec<Act>, why: String) -> Option<Thought> {
    Some(Thought::Act(Plan {
        acts,
        target: place(screen),
        terminal: None,
        why,
        source: Source::Rule,
    }))
}

fn command_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    }
}

pub(super) fn keys(chord: &[&str]) -> Act {
    Act::Keys {
        chord: chord.iter().map(|k| k.to_string()).collect(),
    }
}

/// A key or chord by name: `enter`, `ctrl+shift+t`.
fn chord(text: &str) -> Option<Vec<String>> {
    let text = text
        .to_ascii_lowercase()
        .replace("page up", "pageup")
        .replace("page down", "pagedown");
    let mut out: Vec<String> = Vec::new();
    for part in text.split(['+', ' ']).filter(|p| !p.is_empty()) {
        let key = match part {
            "control" | "ctrl" => "ctrl",
            "command" | "cmd" => "cmd",
            "option" | "alt" => "alt",
            "shift" => "shift",
            "super" | "meta" | "win" => "super",
            "return" | "enter" => "enter",
            "esc" | "escape" => "escape",
            "tab" | "space" | "backspace" | "delete" | "up" | "down" | "left" | "right"
            | "pageup" | "pagedown" | "home" | "end" => part,
            f if f.len() > 1
                && f.starts_with('f')
                && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
            {
                f
            }
            c if c.chars().count() == 1 && !out.is_empty() => c,
            _ => return None,
        };
        out.push(key.to_string());
    }
    (!out.is_empty()).then_some(out)
}

/// `text` split at the last `marker`, matched without case.
fn around<'a>(text: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    let at = text.to_ascii_lowercase().rfind(marker)?;
    Some((&text[..at], &text[at + marker.len()..]))
}

fn unquote(text: &str) -> &str {
    let t = text.trim();
    for (open, close) in [('"', '"'), ('“', '”'), ('\'', '\''), ('`', '`')] {
        if let Some(inner) = t.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
            return inner;
        }
    }
    t
}

fn many(count: usize, name: &str) -> Thought {
    Thought::Ask(format!("{count} controls are named \"{name}\". Which one?"))
}

/// What a rule makes of one part of a request, or `None` to ask a model.
pub(super) fn read(part: &str, screen: &Screen) -> Option<Thought> {
    let text = part.trim().trim_end_matches(['.', '!']).trim();
    // ASCII lowering keeps every byte offset, so `text` can be cut where `lower` matched.
    let lowered = text.to_ascii_lowercase();
    let lead = if lowered.starts_with("please ") { 7 } else { 0 };
    let (text, lower) = (&text[lead..], &lowered[lead..]);
    let all = &screen.terminals;

    let everyone = || status(all.iter().enumerate().collect());
    if matches!(
        lower,
        "status" | "terminals" | "show terminals" | "list terminals"
    ) {
        return Some(everyone());
    }
    if lower.starts_with("what") && lower.trim_end_matches('?').ends_with(" doing") {
        if lower.contains("each terminal") || lower.contains("terminals") {
            return Some(everyone());
        }
        if let Some(what) = ["what is ", "what's "]
            .iter()
            .find_map(|p| lower.strip_prefix(p))
            .and_then(|r| r.trim_end_matches('?').strip_suffix(" doing"))
        {
            return Some(status(terminals(what, all)));
        }
    }
    if let Some(rest) = lower.strip_prefix("answer ") {
        let (what, answer) = around(rest, " with ")?;
        let answer = unquote(&text[text.len() - answer.len()..]);
        let asking: Vec<_> = terminals(what, all)
            .into_iter()
            .filter(|(_, t)| t.state == State::Asking)
            .collect();
        return Some(match one(what, asking) {
            Err(thought) => *thought,
            Ok((i, t)) => match reply(t, answer) {
                Some(acts) => into(
                    i,
                    t,
                    acts,
                    format!("Answer {} with \"{answer}\".", name_of(i, t)),
                ),
                None => Thought::Say(format!("{} does not offer \"{answer}\".", name_of(i, t))),
            },
        });
    }
    if lower.starts_with("tell ") {
        let rest = &text[5..];
        let at = rest.to_ascii_lowercase().find(" to ")?;
        let (who, message) = (&rest[..at], unquote(&rest[at + 4..]));
        return Some(match one(who, terminals(who, all)) {
            Err(thought) => *thought,
            Ok((i, t)) => typed(i, t, message, true),
        });
    }
    for (verb, enter) in [("run ", true), ("type ", false), ("enter ", true)] {
        if !lower.starts_with(verb) {
            continue;
        }
        let rest = &text[verb.len()..];
        if let Some((what, who)) = around(rest, " into ").or_else(|| around(rest, " in ")) {
            let who_lower = who.to_ascii_lowercase();
            if who_lower.contains("terminal") || who_lower.ends_with(" tab") {
                return Some(match one(who, terminals(who, all)) {
                    Err(thought) => *thought,
                    Ok((i, t)) => typed(i, t, unquote(what), enter),
                });
            }
        }
    }
    if let Some(rest) = ["switch to ", "go to ", "focus ", "show "]
        .iter()
        .find_map(|p| lower.strip_prefix(p))
    {
        if rest.contains("terminal") || rest.ends_with(" tab") {
            let found = terminals(rest, all);
            if !found.is_empty() {
                return Some(match one(rest, found) {
                    Err(thought) => *thought,
                    Ok((i, t)) => into(
                        i,
                        t,
                        vec![Act::Reach { element: t.element }],
                        format!("Switch to {}.", name_of(i, t)),
                    ),
                });
            }
        }
        let want = label(rest);
        let windows: Vec<_> = screen
            .windows
            .iter()
            .filter(|w| w.app.to_lowercase() == want || w.title.to_lowercase() == want)
            .collect();
        if let [w] = windows.as_slice() {
            return act(
                screen,
                vec![Act::Focus { window: w.id }],
                format!("Switch to {}.", w.app),
            );
        }
    }

    match lower {
        "new tab" | "open a new tab" | "open new tab" => {
            let chord: &[&str] = match &screen.window {
                Some(w) if guard::terminal_window(w) && !cfg!(target_os = "macos") => {
                    &["ctrl", "shift", "t"]
                }
                _ => &[command_key(), "t"],
            };
            return act(screen, vec![keys(chord)], "Open a new tab.".into());
        }
        "close tab" | "close the tab" | "close this tab" => {
            return act(
                screen,
                vec![keys(&[command_key(), "w"])],
                "Close the tab.".into(),
            )
        }
        "close" | "close window" | "close the window" | "close this window" => {
            let chord: &[&str] = if cfg!(target_os = "macos") {
                &["cmd", "w"]
            } else {
                &["alt", "f4"]
            };
            return act(screen, vec![keys(chord)], "Close the window.".into());
        }
        _ => {}
    }

    if lower.starts_with("scroll") {
        let w = words(lower);
        let up = w.iter().any(|w| w == "up");
        if up || w.iter().any(|w| w == "down") {
            let lines = w
                .iter()
                .find_map(|w| w.parse::<i32>().ok())
                .map_or(5, |n| n.clamp(1, 100));
            let (x, y) = screen.window.as_ref()?.rect.center();
            return act(
                screen,
                vec![Act::Scroll {
                    x,
                    y,
                    lines: if up { lines } else { -lines },
                }],
                format!("Scroll {}.", if up { "up" } else { "down" }),
            );
        }
    }

    if lower.starts_with("type ") {
        let what = unquote(&text[5..]);
        return act(
            screen,
            vec![Act::Type { text: what.into() }],
            format!("Type \"{what}\"."),
        );
    }

    if let Some(verb) = ["press ", "hit ", "click ", "tap ", "select "]
        .iter()
        .find(|v| lower.starts_with(**v))
    {
        let name = &text[verb.len()..];
        match find(name, &screen.elements) {
            Found::One(e) => {
                return act(
                    screen,
                    vec![Act::Press { element: e.id }],
                    format!("Press \"{}\".", e.name),
                )
            }
            Found::Many(n, name) => return Some(many(n, &name)),
            Found::None => {}
        }
        if matches!(*verb, "press " | "hit ") {
            if let Some(chord) = chord(name.trim()) {
                return act(
                    screen,
                    vec![Act::Keys { chord }],
                    format!("Press {}.", name.trim()),
                );
            }
        }
        return None;
    }

    if let Some(keys) = sum(lower) {
        let pressed: Option<Vec<Act>> = keys
            .iter()
            .map(|k| pad(k, &screen.elements).map(|e| Act::Press { element: e.id }))
            .collect();
        if let Some(acts) = pressed {
            return act(screen, acts, format!("Press {}.", keys.join(" ")));
        }
    }

    if let Some(rest) = ["open ", "launch "]
        .iter()
        .find_map(|p| lower.strip_prefix(p))
    {
        let target = &text[text.len() - rest.len()..];
        let want = label(target);
        let windows: Vec<_> = screen
            .windows
            .iter()
            .filter(|w| w.app.to_lowercase() == want)
            .collect();
        if let [w] = windows.as_slice() {
            return act(
                screen,
                vec![Act::Focus { window: w.id }],
                format!("Switch to {}.", w.app),
            );
        }
        match find(target, &screen.elements) {
            Found::One(e) if label(&e.name) == want => {
                return act(
                    screen,
                    vec![Act::Press { element: e.id }],
                    format!("Press \"{}\".", e.name),
                )
            }
            Found::Many(n, name) => return Some(many(n, &name)),
            _ => {}
        }
        // The name as the person wrote it; some launchers care about case.
        let mut name = target.trim();
        if name.to_ascii_lowercase().starts_with("the ") {
            name = &name[4..];
        }
        if name.to_ascii_lowercase().ends_with(" app") {
            name = &name[..name.len() - 4];
        }
        let target = name.to_string();
        return act(
            screen,
            vec![Act::Open {
                target: target.clone(),
            }],
            format!("Open {target}."),
        );
    }

    // A bare label.
    match find(text, &screen.elements) {
        Found::One(e) if label(&e.name) == label(text) => act(
            screen,
            vec![Act::Press { element: e.id }],
            format!("Press \"{}\".", e.name),
        ),
        Found::Many(n, name) => Some(many(n, &name)),
        _ => None,
    }
}
