//! Which control a name means. A control is matched as it is written, then by
//! what it means in any language, then by its words, then by how close it
//! sounds. The first of these that finds anything decides.

use super::lang::{self, edits, plain};
use crate::guard::words;
use crate::{Element, Role};

/// A name as a request says it.
#[derive(Clone, Debug, Default)]
pub(super) struct Name {
    /// As said, for replies.
    pub said: String,
    /// Folded, without articles.
    full: String,
    /// Without the word for its kind: "save button" is "save".
    pub bare: String,
    /// The kind of control the request said it is: `button`, `field`, `tab`.
    pub role: Option<&'static str>,
    /// The same name without a case ending written onto it, tried when the
    /// name as said finds nothing: an ending may be part of the word.
    pub stem: Option<Box<Name>>,
}

const KINDS: &[(&str, &str)] = &[
    ("w.role_button", "button"),
    ("w.role_field", "field"),
    ("w.role_tab", "tab"),
    ("w.role_link", "link"),
    ("w.role_menu", "menu"),
    ("w.role_check", "check"),
    ("w.role_app", "app"),
    ("w.role_page", "page"),
];

fn wide(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}')
}

/// Chinese writes its words together; every other script spaces them.
fn joined(word: &str) -> bool {
    word.chars().all(|c| matches!(c, '\u{4e00}'..='\u{9fff}'))
}

/// `text` without `word` at its start, when a word ends there.
fn after<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(word)?;
    let apart = rest.starts_with(' ') || word.ends_with('\'') || joined(word);
    let rest = rest.trim_start();
    (apart && !rest.is_empty()).then_some(rest)
}

fn before<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let rest = text.strip_suffix(word)?;
    let apart = rest.ends_with(' ') || joined(word);
    let rest = rest.trim_end();
    (apart && !rest.is_empty()).then_some(rest)
}

pub(super) fn name(said: &str, tongue: usize) -> Name {
    let said = said
        .trim()
        .trim_matches(|c: char| "\"'“”«»「」".contains(c))
        .trim()
        .to_string();
    let mut full = plain(&said);
    let strip = |text: &mut String| loop {
        let next = lang::list(tongue, "w.article")
            .iter()
            .chain(lang::list(0, "w.article"))
            .find_map(|w| after(text, w));
        match next {
            Some(rest) => *text = rest.to_string(),
            None => break,
        }
    };
    strip(&mut full);
    let stem = lang::list(tongue, "w.particle")
        .iter()
        .find_map(|particle| {
            let rest = said.strip_suffix(particle.as_str())?.trim_end();
            (rest.chars().count() >= 2).then(|| Box::new(name(rest, tongue)))
        });
    let mut bare = full.clone();
    let mut role = None;
    for (key, kind) in KINDS {
        for word in lang::all(key) {
            if let Some(rest) = before(&bare, word).or_else(|| after(&bare, word)) {
                bare = rest.to_string();
                role = Some(*kind);
                break;
            }
        }
    }
    strip(&mut bare);
    Name {
        said,
        full,
        bare,
        role,
        stem,
    }
}

/// A control's name as it is compared: without a key hint or trailing dots.
pub(super) fn label(text: &str) -> String {
    let t = plain(text);
    let t = match t.rfind(" (") {
        Some(at) if t.ends_with(')') && t[at..].contains('+') => t[..at].to_string(),
        _ => t,
    };
    t.trim_end_matches(['.', '…', ':']).trim().to_string()
}

pub(super) fn usable(e: &&Element) -> bool {
    e.enabled && e.showing && !e.secret && !e.name.trim().is_empty()
}

fn compact(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// One word heard or spelt nearly as another: an ending, or a letter or two.
pub(super) fn near(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (la, lb) = (a.chars().count(), b.chars().count());
    if la < 4 || lb < 4 || a.chars().any(wide) || a.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let shared = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let ending = shared >= 4 && shared + 2 >= la.max(lb);
    let slip = if la >= 9 { 2 } else { usize::from(la >= 5) };
    ending || (slip > 0 && edits(a, b) <= slip)
}

fn same_meaning(a: &str, b: &str) -> bool {
    let theirs = lang::meanings(b);
    lang::meanings(a).iter().any(|m| theirs.contains(m))
}

/// How well a control's label answers to a name; lower is better.
fn tier(want: &Name, wanted: &[String], label: &str) -> Option<u8> {
    if label == want.full {
        return Some(0);
    }
    if label == want.bare {
        return Some(1);
    }
    if same_meaning(&want.bare, label) {
        return Some(2);
    }
    let have = words(label);
    // A long label that merely contains the words is about something else.
    if !wanted.is_empty()
        && have.len() <= wanted.len() + 4
        && wanted.iter().all(|w| have.contains(w))
    {
        return Some(3);
    }
    if want.bare.chars().any(wide) {
        let (short, long) = if want.bare.len() < label.len() {
            (want.bare.as_str(), label)
        } else {
            (label, want.bare.as_str())
        };
        if short.chars().count() >= 2 && long.contains(short) {
            return Some(3);
        }
    }
    let (a, b) = (compact(&want.bare), compact(label));
    if !a.is_empty() && a == b {
        return Some(4);
    }
    let close = !wanted.is_empty()
        && have.len() <= wanted.len() + 1
        && wanted.iter().all(|w| have.iter().any(|h| near(w, h)));
    (close || near(&a, &b)).then_some(5)
}

fn fits(role: &str, element: &Element) -> bool {
    match role {
        "button" => element.role == Role::Button,
        "field" => matches!(element.role, Role::Field | Role::Text),
        "tab" => element.role == Role::Tab,
        "link" => element.role == Role::Link,
        "menu" => matches!(element.role, Role::Menu | Role::Item),
        "check" => matches!(element.role, Role::Check | Role::Radio),
        _ => true,
    }
}

/// The controls a name means, in reading order. More than one means they fit
/// equally well.
pub(super) fn matches<'a>(
    want: &Name,
    pool: impl IntoIterator<Item = &'a Element>,
) -> Vec<&'a Element> {
    let pool: Vec<&Element> = pool.into_iter().collect();
    let found = said(want, &pool);
    match &want.stem {
        Some(stem) if found.is_empty() => matches(stem, pool),
        _ => found,
    }
}

fn said<'a>(want: &Name, pool: &[&'a Element]) -> Vec<&'a Element> {
    if want.bare.is_empty() {
        return Vec::new();
    }
    let wanted = words(&want.bare);
    let mut best = u8::MAX;
    let mut found: Vec<&Element> = Vec::new();
    for &e in pool {
        let Some(t) = tier(want, &wanted, &label(&e.name)) else {
            continue;
        };
        if t < best {
            best = t;
            found.clear();
        }
        if t == best {
            found.push(e);
        }
    }
    // A button and the label drawn on it are one control.
    if found.iter().any(|e| e.role != Role::Text) {
        found.retain(|e| e.role != Role::Text);
    }
    if let Some(role) = want.role {
        if found.iter().any(|e| fits(role, e)) {
            found.retain(|e| fits(role, e));
        }
    }
    found.sort_by_key(|e| (e.rect.y, e.rect.x));
    found
}

/// The controls a model should see, the likeliest first, and whether any of
/// them shares a word or a meaning with the request.
pub(super) fn rank<'a>(part: &str, elements: &'a [Element]) -> (Vec<&'a Element>, bool) {
    let wanted = words(&plain(part));
    let meant: Vec<&str> = wanted
        .iter()
        .flat_map(|w| lang::meanings(w).iter().copied())
        .collect();
    let mut scored: Vec<(usize, &Element)> = elements
        .iter()
        .filter(usable)
        .map(|e| {
            let name = label(&e.name);
            let mut score: usize = words(&name)
                .iter()
                .map(|w| {
                    if wanted.contains(w) {
                        4
                    } else {
                        usize::from(
                            w.len() > 2
                                && wanted
                                    .iter()
                                    .any(|x| x.contains(w.as_str()) || w.contains(x.as_str())),
                        )
                    }
                })
                .sum();
            if lang::meanings(&name).iter().any(|m| meant.contains(m)) {
                score += 4;
            }
            (score, e)
        })
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let any = scored.first().is_some_and(|(score, _)| *score > 0);
    (scored.into_iter().map(|(_, e)| e).collect(), any)
}
