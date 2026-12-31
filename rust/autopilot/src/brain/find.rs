//! Which control a name means. A control is matched as it is written, then by
//! what it means in any language, then by its words, then by how close it
//! sounds. The first of these that finds anything decides.

use super::gists::gist;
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
    // "the calculator app, please".
    let said = if said.contains(',') {
        lang::trimmed(&said)
    } else {
        said
    };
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
        })
        // "documents folder" is Documents; "new folder" is not New.
        .or_else(|| {
            let rest =
                lang::all("w.holder").find_map(|w| before(&full, w).or_else(|| after(&full, w)))?;
            (!lang::is("w.position", rest)).then(|| Box::new(name(rest, tongue)))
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
    // A colour says which it looks like, not what it is called.
    let known = !lang::meanings(&bare).is_empty();
    if let Some(rest) = lang::all("w.colour")
        .filter(|_| !known)
        .find_map(|w| after(&bare, w))
    {
        bare = rest.to_string();
    }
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
    let mut out = String::with_capacity(text.len());
    label_into(text, &mut out);
    out
}

fn label_into(text: &str, out: &mut String) {
    lang::plain_into(text, out);
    if let Some(at) = out.rfind(" (") {
        if out.ends_with(')') && out[at..].contains('+') {
            out.truncate(at);
        }
    }
    out.truncate(out.trim_end_matches(['.', '…', ':']).trim_end().len());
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
    // Four letters allow one slip, when the first is right: "scar" is "star".
    let slip = if la >= 9 {
        2
    } else {
        usize::from(la >= 5 || a.chars().next() == b.chars().next())
    };
    ending || (slip > 0 && la.abs_diff(lb) <= slip && edits(a, b) <= slip)
}

/// The words of a label already folded.
fn parts(label: &str) -> impl Iterator<Item = &str> {
    label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// What a name is compared by, worked out once for all the controls.
struct Want<'a> {
    name: &'a Name,
    words: Vec<&'a str>,
    meant: &'static [&'static str],
    squeezed: String,
    length: usize,
    wide: bool,
}

impl<'a> Want<'a> {
    fn new(name: &'a Name) -> Self {
        let squeezed = compact(&name.bare);
        Want {
            name,
            words: parts(&name.bare).collect(),
            meant: lang::meanings(&name.bare),
            length: squeezed.chars().count(),
            squeezed,
            wide: name.bare.chars().any(wide),
        }
    }

    /// How well a control's label answers to the name; lower is better.
    fn tier(&self, label: &str) -> Option<u8> {
        let bare = self.name.bare.as_str();
        if label == self.name.full {
            return Some(0);
        }
        if label == bare {
            return Some(1);
        }
        if !self.meant.is_empty() && lang::meanings(label).iter().any(|m| self.meant.contains(m)) {
            return Some(2);
        }
        // A long label often opens with the name: "Design Review. Starts ...".
        if !bare.is_empty()
            && label
                .strip_prefix(bare)
                .is_some_and(|rest| rest.starts_with(". "))
        {
            return Some(3);
        }
        let holds = |w: &&str| parts(label).any(|h| h == *w);
        // A long label that merely contains the words is about something else.
        if !self.words.is_empty()
            && self.words.iter().all(holds)
            && parts(label).count() <= self.words.len() + 4
        {
            return Some(3);
        }
        if self.wide {
            let (short, long) = if bare.len() < label.len() {
                (bare, label)
            } else {
                (label, bare)
            };
            if short.chars().count() >= 2 && long.contains(short) {
                return Some(3);
            }
        }
        let squeezed = || label.chars().filter(|c| c.is_alphanumeric());
        let length = squeezed().count();
        if self.length > 0 && length == self.length && self.squeezed.chars().eq(squeezed()) {
            return Some(4);
        }
        let close = !self.words.is_empty()
            && parts(label).count() <= self.words.len() + 1
            && self.words.iter().all(|w| parts(label).any(|h| near(w, h)));
        // Names two letters apart in length are the only ones that can be near.
        (close || length.abs_diff(self.length) <= 2 && near(&self.squeezed, &compact(label)))
            .then_some(5)
    }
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

/// The fields whose own label is among the words said: "Email" for "the email
/// address". The longest such label is the one meant.
pub(super) fn shorter<'a>(want: &Name, pool: &[&'a Element]) -> Vec<&'a Element> {
    let said: Vec<&str> = parts(&want.bare).collect();
    let mut best = 0;
    let mut found = Vec::new();
    for &e in pool {
        let label = label(&e.name);
        let length = parts(&label).count();
        if length < best.max(1) || !parts(&label).all(|w| said.contains(&w)) {
            continue;
        }
        if length > best {
            best = length;
            found.clear();
        }
        found.push(e);
    }
    found
}

/// Whether `inner` is drawn wholly inside the larger `outer` of the same name.
pub(super) fn wraps(outer: &Element, inner: &Element) -> bool {
    let (o, i) = (outer.rect, inner.rect);
    let area = |r: crate::Rect| i64::from(r.w) * i64::from(r.h);
    outer.name == inner.name
        && area(i) > 0
        && area(o) > area(i)
        && o.holds(i.x, i.y)
        && o.holds(i.x + i.w - 1, i.y + i.h - 1)
}

fn said<'a>(want: &Name, pool: &[&'a Element]) -> Vec<&'a Element> {
    if want.bare.is_empty() {
        return Vec::new();
    }
    let wanted = Want::new(want);
    let mut label = String::new();
    let mut best = u8::MAX;
    let mut found: Vec<&Element> = Vec::new();
    for &e in pool {
        label_into(&e.name, &mut label);
        let Some(t) = wanted.tier(&label) else {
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
    // A button and the label drawn on it are one control: the button.
    if found.iter().any(|e| e.role != Role::Text) {
        found.retain(|e| e.role != Role::Text);
    }
    // A row and the cell drawn in it under one name are one control: the inner.
    if found.len() > 1 {
        let all = found.clone();
        found.retain(|outer| !all.iter().any(|inner| wraps(outer, inner)));
    }
    if let Some(role) = want.role {
        if found.iter().any(|e| fits(role, e)) {
            found.retain(|e| fits(role, e));
        } else if lang::is("w.position", &want.bare) {
            // "the next tab" is not a button called Next.
            found.clear();
        }
    }
    found.sort_by_key(|e| (e.rect.y, e.rect.x));
    found
}

/// The controls a model should see, the likeliest first, and whether any of
/// them shares a word or a meaning with the request. Where no name does, what
/// the control is for in `app` decides.
pub(super) fn rank<'a>(
    part: &str,
    elements: &'a [Element],
    app: &str,
) -> (Vec<&'a Element>, bool) {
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
    if scored.iter().all(|(score, _)| *score == 0) {
        for (score, e) in &mut scored {
            if let Some(gist) = gist(app, &e.name) {
                let told = words(&plain(gist));
                *score = wanted.iter().filter(|w| told.contains(w)).count();
            }
        }
    }
    // Among equals, a control unlike the others says more than one of a
    // hundred alike, so it stays within what a model is shown.
    let shape =
        |e: &Element| -> String { e.name.chars().filter(|c| !c.is_ascii_digit()).collect() };
    let mut alike = std::collections::HashMap::<String, usize>::new();
    for (_, e) in &scored {
        *alike.entry(shape(e)).or_default() += 1;
    }
    scored.sort_by_key(|(score, e)| (std::cmp::Reverse(*score), alike[&shape(e)]));
    let any = scored.first().is_some_and(|(score, _)| *score > 0);
    (scored.into_iter().map(|(_, e)| e).collect(), any)
}
