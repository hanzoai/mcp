//! The requests that need no model. The kind comes from the request alone; the
//! screen only says which control it means, and never adds an act the request
//! did not ask for.

use super::apps::Apps;
use super::find::{self, name, Name};
use super::lang::{self, say, Request};
use super::size::{sized, Ask, Side};
use super::sum::{pad, sequence, sum, worth};
use super::terminal::{into, name_of, one, reply, status, terminals, typed};
use super::{Eyes, Menus, Plan, Screen, Thought};
use crate::guard;
use crate::{Act, Element, Rect, Risk, Role, Source, State, Step};
use hanzo_computer::Button;
use std::sync::Mutex;

/// The focused window, in words.
pub(super) fn place(screen: &Screen) -> String {
    match &screen.window {
        Some(w) if w.title.is_empty() => w.app.clone(),
        Some(w) => format!("{} ({})", w.app, w.title),
        None => "the screen".into(),
    }
}

/// Whether a window goes by this name: its application, the last part of that,
/// or its title, in any language.
pub(super) fn called(window: &crate::Window, name: &str) -> bool {
    let app = lang::plain(&window.app);
    let short = app.rsplit(['.', '-', '_']).next().unwrap_or_default();
    let meant = lang::meanings(name);
    [app.as_str(), short, lang::plain(&window.title).as_str()]
        .iter()
        .any(|have| *have == name || lang::meanings(have).iter().any(|m| meant.contains(m)))
}

/// The number a slider is asked to stand at. One that counts from nothing to
/// one is told in hundredths: "40%" is 0.4 where it stands at 0.75.
fn level(said: &str, now: Option<&str>) -> Option<f64> {
    let digits = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',' | '-');
    let end = said.find(|c| !digits(c)).unwrap_or(said.len());
    let (number, unit) = said.split_at(end);
    let number: f64 = number.replace(',', ".").parse().ok()?;
    if unit.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let now = now.map(str::trim).unwrap_or_default();
    let whole = now.parse::<f64>().is_ok_and(|n| (0.0..=1.0).contains(&n))
        && (now.contains('.') || unit.trim_start().starts_with('%'));
    Some(if whole && number > 1.0 {
        number / 100.0
    } else {
        number
    })
}

/// Applications that show pages, by a word of their name.
const BROWSERS: &[&str] = &[
    "firefox", "chrom", "safari", "edge", "msedge", "brave", "opera", "vivaldi", "browser",
];
/// Applications that walk folders, by a word of their name.
const FOLDERS: &[&str] = &[
    "files", "nautilus", "finder", "explorer", "dolphin", "thunar",
];

/// Whether a word of an application's name begins with one of these.
fn named(app: &str, names: &[&str]) -> bool {
    app.split(|c: char| !c.is_alphanumeric())
        .any(|word| names.iter().any(|n| word.starts_with(n)))
}

/// Whether the application shows pages.
pub(super) fn browses(app: &str) -> bool {
    named(&lang::plain(app), BROWSERS)
}

/// Whether a label says it holds a password or a code.
fn secretive(label: &str) -> bool {
    let mut label = format!(" {} ", find::label(label));
    // "palabras clave" are keywords, not a key.
    for plain in lang::all("w.keywords") {
        label = label.replace(plain, "");
    }
    lang::all("w.secret").any(|w| {
        if w.is_ascii() {
            label.contains(&format!(" {w} "))
        } else {
            label.contains(w)
        }
    })
}

fn addresses(label: &str) -> bool {
    label.split(' ').any(|word| lang::is("w.address", word))
}

/// The fields a name means. An address bar is what says it holds an address,
/// and a search box is not the address bar.
fn preferred<'a>(want: &Name, fields: &[&'a Element]) -> Vec<&'a Element> {
    let address = |e: &&Element| addresses(&find::label(&e.name));
    // "The address bar", not "the shipping address".
    if lang::is("w.address", &want.bare) {
        return fields.iter().copied().filter(address).collect();
    }
    let mut found = find::matches(want, fields.iter().copied());
    if found.is_empty() {
        found = find::shorter(want, fields);
    }
    if found.len() > 1 && lang::meanings(&want.bare).contains(&"search") {
        found.retain(|e| !address(e));
    }
    found
}

/// The window and what can be used in it, in words.
pub(super) fn summary(screen: &Screen, tongue: usize) -> String {
    let names: Vec<&str> = screen
        .elements
        .iter()
        .filter(find::usable)
        .map(|e| e.name.trim())
        .collect();
    let mut listed = names
        .iter()
        .take(20)
        .map(|n| n.chars().take(40).collect::<String>())
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > 20 {
        listed.push_str(&format!(" +{}", names.len() - 20));
    }
    say(tongue, "m.screen", &[("x", &place(screen)), ("v", &listed)])
}

/// What a rule makes of one part of a request.
#[derive(Debug)]
pub(super) enum Out {
    Act {
        plan: Plan,
        /// What is left of this part once the act has had its effect.
        then: Option<String>,
    },
    /// Controls of one name, each a press that can be taken back: one and then
    /// the others.
    Twins(Plan, Vec<Plan>),
    /// Answered, or already as asked.
    Say(String),
    /// Declined, or cannot be done.
    No(String),
    /// No rule knows a way to it from here; a model may see one.
    Lost(String),
    Ask(String),
    /// The control named is not showing.
    Missing(Name),
    /// No rule covers it.
    Unknown {
        question: bool,
    },
}

/// What was last done, so it can be corrected.
#[derive(Clone, Debug)]
struct Done {
    acts: Vec<Act>,
    /// The controls that fitted the name as well as the one chosen.
    peers: Vec<u64>,
    /// Flips a state, so doing it again undoes it.
    switch: bool,
    /// The application it was done in.
    app: String,
    /// What the control pressed was called.
    name: String,
}

/// How far a request about a thing of the person's has come.
#[derive(Debug)]
pub(super) enum Aim {
    /// The tab it is under is in front.
    Under(String),
    /// It is chosen.
    Thing {
        name: String,
        /// What is left of the request once the deed is done.
        rest: Option<String>,
        /// Its other commands have been brought up.
        deep: bool,
    },
    /// The new one is filled in.
    Filled,
}

/// What the brain remembers between requests. Control ids are only used again
/// while they are still on the screen.
#[derive(Debug, Default)]
pub(super) struct Past {
    last: Option<Done>,
    /// The controls a question was asked about.
    asked: Vec<u64>,
    /// What the part being read has chosen so far.
    pub aim: Option<Aim>,
    /// The part being read and the one read before it.
    now: String,
    before: String,
    /// The language last understood.
    pub tongue: usize,
}

impl Past {
    /// Remembers controls offered to the person, for "the second one".
    pub fn offer(&mut self, ids: Vec<u64>) {
        self.asked = ids;
    }

    /// The one asked-about control that `said` points to: by its order or
    /// place, else by words from its name or what stands nearest to it.
    pub(super) fn chosen<'a>(&self, said: &str, screen: &'a Screen) -> Option<&'a Element> {
        let usable = |e: &&Element| e.showing && e.enabled && !e.secret;
        let mut found: Vec<&Element> = self
            .asked
            .iter()
            .filter_map(|id| screen.elements.iter().find(|e| e.id == *id))
            .filter(usable)
            .collect();
        if found.len() < 2 {
            return None;
        }
        found.sort_by_key(|e| (e.rect.y, e.rect.x));
        let low = lang::plain(said);
        let has = |key: &str| {
            lang::all(key).any(|w| {
                if w.is_ascii() {
                    low.split(' ').any(|s| s == w) || low == w || w.contains(' ') && low.contains(w)
                } else {
                    low.contains(w)
                }
            })
        };
        let ordinal = lang::all("w.ord")
            .enumerate()
            .filter(|(_, w)| low.contains(*w))
            .max_by_key(|(_, w)| w.len())
            // Every language lists the same five, in order.
            .map(|(i, _)| i % 5);
        if let Some(n) = ordinal {
            found.get(n).copied()
        } else if has("w.last") {
            found.last().copied()
        } else if has("w.top") {
            found.iter().min_by_key(|e| e.rect.y).copied()
        } else if has("w.bottom") {
            found.iter().max_by_key(|e| e.rect.y).copied()
        } else if has("w.left") {
            found.iter().min_by_key(|e| e.rect.x).copied()
        } else if has("w.right") {
            found.iter().max_by_key(|e| e.rect.x).copied()
        } else {
            described(&low, &found, screen)
        }
    }

    fn hear(&mut self, part: &str) {
        if self.now != part {
            self.before = std::mem::replace(&mut self.now, part.to_string());
            self.aim = None;
        }
    }

    pub fn before(&self) -> &str {
        &self.before
    }

    /// The application the last act opened.
    pub fn opened(&self) -> Option<String> {
        match self.last.as_ref()?.acts.as_slice() {
            [Act::Open { target }] if !target.contains("://") => Some(target.clone()),
            _ => None,
        }
    }

    /// Whether the last act flips a state.
    pub fn flips(&self) -> bool {
        self.last.as_ref().is_some_and(|d| d.switch)
    }
}

/// The one of `found` whose name, or a name standing nearer to it than to the
/// others, holds the most of the words said.
fn described<'a>(said: &str, found: &[&'a Element], screen: &Screen) -> Option<&'a Element> {
    let apart = |a: &Element, b: &Element| {
        let ((ax, ay), (bx, by)) = (a.rect.center(), b.rect.center());
        i64::from(ax - bx).pow(2) + i64::from(ay - by).pow(2)
    };
    let mut about: Vec<String> = found
        .iter()
        .map(|e| format!("{} {}", e.name, e.within.join(" ")))
        .collect();
    for other in &screen.elements {
        if found.iter().any(|e| e.id == other.id) {
            continue;
        }
        if let Some((at, _)) = found
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| apart(e, other))
        {
            about[at] = format!("{} {}", about[at], other.name);
        }
    }
    let words: Vec<&str> = said
        .split([' ', ','])
        .filter(|w| w.chars().count() > 2 && !matches!(*w, "the" | "one" | "from" | "that"))
        .collect();
    let score = |text: &String| {
        let text = lang::plain(text);
        let have: Vec<&str> = text.split([' ', ',']).collect();
        words.iter().filter(|w| have.contains(w)).count()
    };
    let scores: Vec<usize> = about.iter().map(score).collect();
    let best = *scores.iter().max()?;
    let mut at = scores.iter().enumerate().filter(|(_, s)| **s == best);
    match (best, at.next(), at.next()) {
        (1.., Some((i, _)), None) => Some(found[i]),
        _ => None,
    }
}

pub(super) struct Cx<'a> {
    pub screen: &'a Screen,
    pub eyes: &'a mut dyn Eyes,
    pub past: &'a mut Past,
    pub apps: &'a Mutex<Option<Apps>>,
    pub lang: usize,
}

pub(super) fn keys(chord: &[&str]) -> Act {
    Act::Keys {
        chord: chord.iter().map(|k| k.to_string()).collect(),
    }
}

/// A key or chord by name: `enter`, `ctrl+shift+t`, or a key's own name in any
/// language.
fn chord(text: &str) -> Option<Vec<String>> {
    // A mark is its own key: "press !".
    let mark = text.trim();
    if mark.len() == 1 && mark.chars().all(|c| c.is_ascii_punctuation()) {
        return Some(vec![mark.to_string()]);
    }
    let mut text = lang::plain(text);
    // "la tecla Intro", "klawisz Escape", "the escape key".
    for lead in lang::all("w.key_lead") {
        if let Some(rest) = text.strip_prefix(&format!("{lead} ")) {
            text = rest.to_string();
        }
    }
    if let Some(rest) = text.strip_suffix(" key") {
        text = rest.to_string();
    }
    for key in [
        "enter",
        "escape",
        "tab",
        "space",
        "backspace",
        "delete",
        "pageup",
        "pagedown",
        "up",
        "down",
        "left",
        "right",
        "home",
        "end",
    ] {
        if lang::is(&format!("w.key_{key}"), &text) {
            return Some(vec![key.to_string()]);
        }
    }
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
            c if c.chars().count() == 1
                && (!out.is_empty() || !c.chars().all(char::is_alphabetic)) =>
            {
                c
            }
            _ => return None,
        };
        out.push(key.to_string());
    }
    const HELD: [&str; 5] = ["ctrl", "super", "cmd", "alt", "shift"];
    let at = |k: &String| HELD.iter().position(|h| h == k).unwrap_or(HELD.len());
    out.sort_by_key(at);
    (out.iter().filter(|k| at(k) == HELD.len()).count() == 1).then_some(out)
}

/// Keys said one after another with no control to press: "7, 8 and 9".
fn several(said: &str) -> Option<Vec<String>> {
    let mut text = lang::plain(&said.replace([',', '，', '、'], " "));
    for joint in lang::all("w.join").chain(lang::all("w.and")) {
        text = text.replace(&format!(" {} ", joint.trim()), " ");
    }
    let keys: Vec<String> = text
        .split_whitespace()
        .flat_map(|w| {
            if w.chars().all(|c| c.is_ascii_digit()) {
                w.chars().map(String::from).collect()
            } else {
                vec![w.to_string()]
            }
        })
        .collect();
    ((2..=20).contains(&keys.len()) && keys.iter().all(|k| k.chars().all(|c| c.is_ascii_digit())))
        .then_some(keys)
}

fn unquote(text: &str) -> &str {
    let t = text.trim();
    for (open, close) in [
        ('"', '"'),
        ('“', '”'),
        ('\'', '\''),
        ('`', '`'),
        ('「', '」'),
        ('«', '»'),
    ] {
        if let Some(inner) = t.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
            return inner.trim();
        }
    }
    t
}

fn plan(screen: &Screen, acts: Vec<Act>, why: String) -> Plan {
    Plan {
        acts,
        target: place(screen),
        terminal: None,
        why,
        source: Source::Rule,
    }
}

/// Whether the box stands next to the row: no further off than two of its
/// heights.
fn adjacent(mark: Rect, row: Rect) -> bool {
    let before = row.x - (mark.x + mark.w);
    let after = mark.x - (row.x + row.w);
    before.max(after) <= 2 * row.h
}

/// Whether the box ends the text's line: after it, with nothing between.
fn trails(mark: &Element, text: &Element, elements: &[Element]) -> bool {
    let from = text.rect.x + text.rect.w;
    let middle = text.rect.center().1;
    mark.rect.x >= from
        && !elements.iter().any(|e| {
            e.showing
                && e.rect.y <= middle
                && middle < e.rect.y + e.rect.h
                && e.rect.x >= from
                && e.rect.x + e.rect.w <= mark.rect.x
        })
}

fn area(r: Rect) -> i64 {
    i64::from(r.w.max(0)) * i64::from(r.h.max(0))
}

/// Visible controls with a name, passwords excluded, disabled ones included.
pub(super) fn shown(screen: &Screen) -> impl Iterator<Item = &Element> {
    screen
        .elements
        .iter()
        .filter(|e| e.showing && !e.secret && !e.name.trim().is_empty())
}

/// The web address a text is, when it is one.
fn address(text: &str) -> Option<String> {
    if text.contains("://") {
        return (!text.contains(' ')).then(|| text.to_string());
    }
    let host = text.split('/').next().unwrap_or_default();
    let known = host.rsplit_once('.').is_some_and(|(name, end)| {
        !name.is_empty() && lang::is("w.domain", &end.to_ascii_lowercase())
    });
    (known && !text.contains(' ') && text.is_ascii()).then(|| format!("https://{text}"))
}

/// A part without its full stop. A mark standing alone is the thing named:
/// "press !".
fn sentence(part: &str) -> &str {
    let part = part.trim();
    let text = part.trim_end_matches(['.', '!', '。', '！']);
    if text.ends_with(' ') {
        part
    } else {
        text
    }
}

/// A line without the character an icon beside it was read as: a box shape, or
/// one Latin letter before other script.
fn behind_icon(line: &str) -> Option<&str> {
    let mut chars = line.chars();
    let first = chars.next()?;
    let rest = chars.as_str();
    let letter = first.is_ascii_alphabetic()
        && rest.starts_with(' ')
        && rest
            .trim_start()
            .chars()
            .next()
            .is_some_and(|c| !c.is_ascii());
    (letter || "口品回曰田□".contains(first)).then(|| rest.trim_start())
}

pub(super) fn field(e: &Element) -> bool {
    matches!(e.role, Role::Field | Role::Text)
}

/// The words to type, without a polite end said after them: "hello, please".
/// Outside English it may also follow a space: "tape bonjour stp".
fn words_of(said: &str, tongue: usize) -> &str {
    let text = unquote(said);
    if text != said.trim() {
        return text;
    }
    let polite = text.char_indices().find(|&(at, c)| {
        let end = lang::plain(text[at..].trim_start_matches([',', '，', ' ']));
        let apart = matches!(c, ',' | '，')
            || c == ' ' && tongue != 0 && !end.chars().any(lang::wide);
        at > 0 && apart && lang::is("w.please", &end)
    });
    polite.map_or(text, |(at, _)| text[..at].trim_end())
}

/// The key a verb for typing also presses: "tape entrée".
fn struck(said: &str, tongue: usize) -> Option<Vec<String>> {
    if unquote(said) != said.trim() {
        return None;
    }
    let low = lang::plain(said);
    let named = lang::list(tongue, "w.typed_key").contains(&low);
    named.then(|| chord(&low)).flatten()
}

impl Cx<'_> {
    pub(super) fn say(&self, key: &str, fill: &[(&str, &str)]) -> String {
        say(self.lang, key, fill)
    }

    fn app(&self) -> String {
        self.screen
            .window
            .as_ref()
            .map(|w| w.app.clone())
            .unwrap_or_default()
    }

    pub(super) fn act(&mut self, acts: Vec<Act>, why: String) -> Out {
        self.past.last = Some(Done {
            acts: acts.clone(),
            peers: Vec::new(),
            switch: false,
            app: self.app(),
            name: String::new(),
        });
        Out::Act {
            plan: plan(self.screen, acts, why),
            then: None,
        }
    }

    pub(super) fn press(&mut self, e: &Element, peers: Vec<u64>, switch: bool) -> Out {
        let pressed = e.name.clone();
        // A menu's own command, open or not, is pressed; a row on the screen is
        // clicked.
        let row = self.screen.elements.iter().any(|x| x.id == e.id);
        let act = if row && e.role == Role::Item && e.showing && area(e.rect) > 0 {
            let (x, y) = e.rect.center();
            Act::Click {
                x,
                y,
                button: Button::Left,
                count: 1,
            }
        } else {
            Act::Press { element: e.id }
        };
        let out = self.act(vec![act], format!("Press \"{}\".", e.name));
        if let Some(done) = &mut self.past.last {
            done.peers = peers;
            done.switch = switch;
            done.name = pressed;
        }
        out
    }

    /// Several controls fit: one short question.
    pub(super) fn which(&mut self, found: &[&Element]) -> Out {
        self.past.asked = found.iter().map(|e| e.id).collect();
        let first = found.first().map(|e| e.name.trim()).unwrap_or_default();
        let same = found
            .iter()
            .all(|e| e.name.trim().eq_ignore_ascii_case(first));
        Out::Ask(if same {
            self.say("m.which", &[("n", &found.len().to_string()), ("x", first)])
        } else {
            let names: Vec<&str> = found.iter().take(4).map(|e| e.name.trim()).collect();
            self.say("m.choices", &[("x", &names.join(", "))])
        })
    }

    /// The one control `want` names, or what to say instead.
    #[allow(clippy::result_large_err)]
    fn one<'s>(&mut self, want: &Name, screen: &'s Screen) -> Result<&'s Element, Out> {
        self.sole(want, &find::matches(want, shown(screen)))
    }

    /// The one of `found` that can be used, or what to say instead.
    #[allow(clippy::result_large_err)]
    fn sole<'s>(&mut self, want: &Name, found: &[&'s Element]) -> Result<&'s Element, Out> {
        let live: Vec<&Element> = found.iter().copied().filter(|e| e.enabled).collect();
        match live.as_slice() {
            [e] => Ok(e),
            [] => match found.first() {
                // A model may see what has to be done first.
                Some(off) => Err(Out::Lost(self.say("m.disabled", &[("x", off.name.trim())]))),
                None => Err(Out::Missing(want.clone())),
            },
            many => Err(self.which(many)),
        }
    }

    fn secret(&self, want: &Name) -> bool {
        secretive(&want.bare)
            || !find::matches(want, self.screen.elements.iter().filter(|e| e.secret)).is_empty()
    }

    /// A control not found by its name may still be read on the screen.
    fn worded(&mut self, want: &Name) -> Option<Out> {
        let words = self.eyes.words().unwrap_or_default();
        let found: Vec<_> = words
            .iter()
            .filter(|w| {
                let line = find::label(&w.text);
                line == want.bare || behind_icon(&line) == Some(want.bare.as_str())
            })
            .collect();
        let [word] = found.as_slice() else {
            return None;
        };
        let (x, y) = word.rect.center();
        let why = format!("Click the words \"{}\".", word.text);
        Some(self.act(
            vec![Act::Click {
                x,
                y,
                button: Button::Left,
                count: 1,
            }],
            why,
        ))
    }

    fn named_press(&mut self, said: &str) -> Out {
        let want = name(said, self.lang);
        let screen = self.screen;
        let mut found = find::matches(&want, shown(screen));
        // The application's own name is in many of its titles: only a control
        // that opens with it is meant.
        if want.bare == lang::plain(&self.app()) {
            found.retain(|e| find::label(&e.name).starts_with(&want.bare));
        }
        match self.sole(&want, &found) {
            Ok(e) => {
                let peers = found.iter().map(|e| e.id).collect();
                self.press(e, peers, matches!(e.role, Role::Check | Role::Radio))
            }
            Err(Out::Missing(want)) => {
                if let Some(out) = sequence(said).and_then(|keys| self.pads(&keys)) {
                    return out;
                }
                if let Some(keys) = several(said) {
                    let acts = keys
                        .into_iter()
                        .map(|k| Act::Keys { chord: vec![k] })
                        .collect();
                    return self.act(acts, format!("Press {}.", said.trim()));
                }
                if let Some(chord) = chord(said) {
                    return self.act(vec![Act::Keys { chord }], format!("Press {}.", said.trim()));
                }
                self.hidden(&want)
                    .or_else(|| self.worded(&want))
                    .unwrap_or(Out::Missing(want))
            }
            Err(Out::Ask(question)) => self.twins(&found).unwrap_or(Out::Ask(question)),
            Err(out) => out,
        }
    }

    /// Controls alike in name and kind, none of which sends, pays or deletes,
    /// are tried in turn. `None` where the person has to say which.
    fn twins(&mut self, found: &[&Element]) -> Option<Out> {
        let live: Vec<&Element> = found.iter().copied().filter(|e| e.enabled).collect();
        let (first, rest) = live.split_first()?;
        let name = find::label(&first.name);
        if name == "save" {
            return None;
        }
        let alike = |e: &Element| {
            matches!(e.role, Role::Button | Role::Link | Role::Tab | Role::Item)
                && e.role == first.role
                && find::label(&e.name) == name
        };
        if !live.iter().all(|e| alike(e) && !self.commits(e)) {
            return None;
        }
        // Duplicate controls nested inside distinct items or beside distinct
        // item cards ask the person which item they meant.
        if let Some(base) = live.first().map(|e| &e.within) {
            if live.iter().any(|e| &e.within != base) {
                return None;
            }
        }
        let apart = |a: &Element, b: &Element| {
            let ((ax, ay), (bx, by)) = (a.rect.center(), b.rect.center());
            i64::from(ax - bx).pow(2) + i64::from(ay - by).pow(2)
        };
        let mut labels: Vec<Option<String>> = vec![None; live.len()];
        for other in &self.screen.elements {
            if !matches!(other.role, Role::Link | Role::Item)
                || live.iter().any(|e| e.id == other.id)
            {
                continue;
            }
            if let Some((at, d2)) = live
                .iter()
                .enumerate()
                .map(|(i, e)| (i, apart(e, other)))
                .min_by_key(|(_, d2)| *d2)
            {
                if d2 <= 150 * 150 && labels[at].is_none() {
                    labels[at] = Some(find::label(&other.name));
                }
            }
        }
        let distinct: std::collections::HashSet<&str> =
            labels.iter().filter_map(|l| l.as_deref()).collect();
        if distinct.len() >= 2 {
            return None;
        }
        let mut others = Vec::new();
        for e in rest {
            if let Out::Act { plan, .. } = self.press(e, Vec::new(), false) {
                others.push(plan);
            }
        }
        let peers = live.iter().map(|e| e.id).collect();
        self.past.asked.clear();
        match self.press(first, peers, false) {
            Out::Act { plan, .. } => Some(Out::Twins(plan, others)),
            _ => None,
        }
    }

    /// Whether pressing the control cannot be taken back.
    fn commits(&self, e: &Element) -> bool {
        let step = Step {
            id: 0,
            acts: vec![Act::Press { element: e.id }],
            target: String::new(),
            terminal: None,
            why: String::new(),
            risk: Risk::Read,
            source: Source::Rule,
        };
        let context = guard::Context {
            window: self.screen.window.clone(),
            elements: self.screen.elements.clone(),
            own: std::process::id(),
            ..guard::Context::default()
        };
        guard::risk(&step, &context) == Risk::Final
    }

    pub(super) fn switch(&mut self, said: &str, on: bool) -> Out {
        let want = name(said, self.lang);
        let screen = self.screen;
        let found = find::matches(&want, shown(screen));
        // The one that has a state is the switch, whatever else has its name.
        let stated: Vec<&Element> = found
            .iter()
            .copied()
            .filter(|e| self.eyes.on(e).is_some())
            .collect();
        // "Show Bluetooth in menu bar" is about the thing, not the thing.
        let about = |e: &&Element| {
            let label = find::label(&e.name);
            label.starts_with("show ") || label.starts_with("hide ")
        };
        let asked = want.bare.starts_with("show ");
        let mut pool = if stated.is_empty() {
            found.clone()
        } else {
            stated.clone()
        };
        pool.retain(|e| asked || !about(e));
        // A switch without a name of its own is named by the text on its line.
        if stated.is_empty() {
            let mut written = pool
                .iter()
                .filter(|e| matches!(e.role, Role::Text | Role::Item));
            let line = written.find_map(|text| {
                let middle = text.rect.center().1;
                screen.elements.iter().find(|e| {
                    matches!(e.role, Role::Check | Role::Radio)
                        && e.enabled
                        && e.showing
                        && e.name.trim().is_empty()
                        && e.rect.y <= middle
                        && middle < e.rect.y + e.rect.h
                        && (adjacent(e.rect, text.rect)
                            || text.role == Role::Text && trails(e, text, &screen.elements))
                })
            });
            if let Some(e) = line {
                pool = vec![e];
            }
        }
        if pool.is_empty() {
            if let Some((first, rest)) = self.pair_of(said) {
                let kind = if on { "on" } else { "off" };
                return match self.switch(&first, on) {
                    Out::Act { plan, .. } => Out::Act {
                        plan,
                        then: Some(lang::phrase(self.lang, kind, &rest)),
                    },
                    Out::Say(_) => self.switch(&rest, on),
                    out => out,
                };
            }
        }
        let e = match pool.as_slice() {
            [e] => *e,
            // "turn on the radio" of an application that is not open opens it.
            // A system setting toggle ("bluetooth", "wi-fi") must not open a
            // utility application whose name holds that word.
            [] if self.known(said) && !lang::is("w.in_settings", &want.bare) => {
                return if on {
                    self.open(said)
                } else {
                    self.quit(said, said)
                }
            }
            [] => return Out::Missing(want),
            many => return self.which(many),
        };
        let title = e.name.trim();
        if !e.enabled {
            return Out::No(self.say("m.disabled", &[("x", title)]));
        }
        let first = lang::plain(title);
        let first = first.split(' ').next().unwrap_or_default();
        // "Disable Wi-Fi" is ticked when what was named is off.
        let negated = lang::all("t.off").any(|v| v == first) || first == "disable";
        match self.eyes.on(e) {
            Some(now) if now == (on != negated) => {
                let key = if on { "m.already_on" } else { "m.already_off" };
                Out::Say(self.say(key, &[("x", title)]))
            }
            Some(_) => self.press(e, Vec::new(), true),
            // A menu of that name is opened to be worked.
            None if e.role == Role::Menu => self.press(e, Vec::new(), false),
            // A button that says the verb itself: "Enable notifications".
            None if !matches!(e.role, Role::Check | Role::Radio)
                && first == if on { "enable" } else { "disable" } =>
            {
                self.press(e, Vec::new(), false)
            }
            // One that does not say how it stands is flipped, once.
            None if matches!(e.role, Role::Check | Role::Radio) => self.press(e, Vec::new(), false),
            None => Out::Lost(self.say("m.noswitch", &[("x", title)])),
        }
    }

    fn write(&mut self, into_field: &str, text: &str, replace: bool) -> Out {
        let text = words_of(text, self.lang);
        let want = name(into_field, self.lang);
        if self.secret(&want) {
            return Out::No(self.say("m.secret", &[]));
        }
        let screen = self.screen;
        let fields: Vec<&Element> = screen
            .elements
            .iter()
            .filter(|e| e.showing && e.enabled && !e.secret && field(e))
            .collect();
        let mut found = preferred(&want, &fields);
        // A field for a code beside the number is not the one meant.
        if found.len() > 1 && !want.bare.contains("code") {
            let plain: Vec<&Element> = found
                .iter()
                .copied()
                .filter(|e| !find::label(&e.name).split(' ').any(|w| w == "code"))
                .collect();
            if !plain.is_empty() {
                found = plain;
            }
        }
        // The only field, where nothing says what it is for.
        if let ([], Some("field"), [e]) = (found.as_slice(), want.role, fields.as_slice()) {
            if e.name.trim().is_empty() {
                found = fields.clone();
            }
        }
        match found.as_slice() {
            [e] if secretive(&e.name) => Out::No(self.say("m.secret", &[])),
            [e] => {
                let mut acts = vec![Act::Reach { element: e.id }];
                if replace && e.value.as_deref() != Some("") {
                    match lang::chord("selectall", false) {
                        Some(chord) => acts.push(Act::Keys { chord }),
                        None => return Out::No(self.say("m.nochord", &[])),
                    }
                }
                acts.push(Act::Type { text: text.into() });
                let into = if e.name.trim().is_empty() {
                    &want.said
                } else {
                    &e.name
                };
                let why = format!("Type \"{text}\" into \"{into}\".");
                self.act(acts, why)
            }
            [] => Out::Missing(want),
            many => self.which(many),
        }
    }

    fn set(&mut self, what: &str, value: &str) -> Out {
        let value = unquote(value);
        let low = lang::plain(value);
        let want = name(what, self.lang);
        let screen = self.screen;
        let found = find::matches(&want, shown(screen));
        let Some(first) = found.first().copied() else {
            return self.choice(&low).unwrap_or(Out::Missing(want));
        };
        if found.iter().any(|e| self.eyes.on(e).is_some()) {
            if lang::is("w.on", &low) {
                return self.switch(what, true);
            }
            if lang::is("w.off", &low) {
                return self.switch(what, false);
            }
        }
        if found.iter().any(|e| field(e)) {
            return self.write(what, value, true);
        }
        if first.role == Role::Slider {
            let e = match self.one(&want, screen) {
                Ok(e) => e,
                Err(out) => return out,
            };
            let title = e.name.trim();
            let Some(value) = level(value, e.value.as_deref()) else {
                return Out::Lost(self.say("m.noslider", &[("x", title)]));
            };
            if e.value.as_deref().and_then(|v| v.trim().parse().ok()) == Some(value) {
                return Out::Say(format!("{title}: {value}"));
            }
            let why = format!("Set {title} to {value}.");
            let value = value.to_string();
            return self.act(
                vec![Act::Set {
                    element: e.id,
                    value,
                }],
                why,
            );
        }
        if first.value.as_deref().map(lang::plain).as_deref() == Some(low.as_str()) {
            return Out::Say(format!("{}: {value}", first.name.trim()));
        }
        // A list or a menu: open it, then choose the value in it.
        let e = match self.one(&want, screen) {
            Ok(e) => e,
            Err(out) => return out,
        };
        match self.press(e, Vec::new(), false) {
            Out::Act { plan, .. } => Out::Act {
                plan,
                then: Some(format!("press {value}")),
            },
            out => out,
        }
    }

    /// Who a message is to and, where said, its subject, each typed into the
    /// field a mail form has for it.
    fn letter(&mut self, to: &str, subject: &str) -> Out {
        let screen = self.screen;
        let mut acts = Vec::new();
        for (field_name, text) in [("w.field_to", to), ("w.field_subject", subject)] {
            if text.is_empty() {
                continue;
            }
            let found = shown(screen)
                .find(|e| e.enabled && field(e) && lang::is(field_name, &find::label(&e.name)));
            let Some(e) = found else {
                return Out::Unknown { question: false };
            };
            acts.push(Act::Reach { element: e.id });
            acts.push(Act::Type {
                text: unquote(text).into(),
            });
        }
        self.act(acts, "Fill in the message.".into())
    }

    fn scroll(&mut self, up: bool, lines: i32) -> Out {
        let Some(window) = &self.screen.window else {
            return Out::Unknown { question: false };
        };
        let (x, y) = window.rect.center();
        self.act(
            vec![Act::Scroll {
                x,
                y,
                lines: if up { lines } else { -lines },
                across: 0,
            }],
            format!("Scroll {}.", if up { "up" } else { "down" }),
        )
    }

    pub(super) fn open(&mut self, said: &str) -> Out {
        let want = name(said, self.lang);
        let screen = self.screen;
        let windows: Vec<_> = screen
            .windows
            .iter()
            .filter(|w| w.pid != std::process::id() && called(w, &want.bare))
            .collect();
        if let ([w], None | Some("app")) = (windows.as_slice(), want.role) {
            if screen.window.as_ref().is_some_and(|front| front.id == w.id) {
                return Out::Say(self.say("m.front", &[("x", &w.title)]));
            }
            return self.act(
                vec![Act::Focus { window: w.id }],
                format!("Switch to {}.", w.app),
            );
        }
        // A control of exactly this name, or one that opens with it: a tab, a
        // link, a menu.
        let found: Vec<&Element> = find::matches(&want, shown(screen))
            .into_iter()
            .filter(|e| {
                let have = find::label(&e.name);
                have == want.bare
                    || lang::meanings(&have)
                        .iter()
                        .any(|m| lang::meanings(&want.bare).contains(m))
                    || matches!(want.role, Some("tab" | "page" | "link" | "menu"))
            })
            .collect();
        match found.as_slice() {
            // Some languages open what English turns on.
            [e] if self.eyes.on(e).is_some() => return self.switch(said, true),
            // An application's own name means the application, not a link.
            [e] if e.enabled
                && want.role != Some("app")
                && !(e.role == Role::Link && self.installed(&want.bare)) =>
            {
                return self.press(e, Vec::new(), false)
            }
            [] | [_] => {}
            // "open the archive" goes to the place, not the command of the name.
            many => {
                let places: Vec<&Element> = many
                    .iter()
                    .copied()
                    .filter(|e| e.enabled && matches!(e.role, Role::Item | Role::Link | Role::Tab))
                    .collect();
                return match places.as_slice() {
                    [e] => {
                        let why = format!("Open \"{}\".", e.name);
                        self.act(vec![Act::Press { element: e.id }], why)
                    }
                    _ => self.which(many),
                };
            }
        }
        if matches!(want.role, Some("tab" | "page" | "link" | "menu")) {
            return Out::Missing(want);
        }
        let mut target = unquote(said).trim().to_string();
        if let Some(address) = address(&target) {
            let why = format!("Open {address}.");
            return self.act(vec![Act::Open { target: address }], why);
        }
        // "this email" and "it" are what is in front, not a program.
        let low = lang::plain(said);
        let pointed = low.split(' ').next().is_some_and(|first| {
            lang::list(self.lang, "w.demonstrative")
                .iter()
                .any(|d| d == first)
        });
        if want.role != Some("app") && (pointed || lang::is("w.back", &low)) {
            return Out::Unknown { question: false };
        }
        // A site's own name is the site, unless an application has it.
        if let Some(home) = lang::home(&want.bare).filter(|_| !self.installed(&want.bare)) {
            return self.act(
                vec![Act::Open {
                    target: home.into(),
                }],
                format!("Open {home}."),
            );
        }
        let installed = {
            let mut apps = self
                .apps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            apps.get_or_insert_with(Apps::system).find(&want)
        };
        match installed.as_slice() {
            [app] => {
                let why = format!("Open {}.", app.name);
                // Where applications are opened by name, the person's own
                // spelling of it is kept.
                let target = if !cfg!(target_os = "linux") && app.open.eq_ignore_ascii_case(&target)
                {
                    target
                } else {
                    app.open.clone()
                };
                self.act(vec![Act::Open { target }], why)
            }
            [] if self.pair(said).is_some() => self.both(said),
            // With no index to say what is installed, the system is asked.
            [] if target.is_ascii() && self.installed_nothing() => {
                // The name as the person wrote it; some launchers care about case.
                for article in ["the ", "The "] {
                    if let Some(rest) = target.strip_prefix(article) {
                        target = rest.to_string();
                    }
                }
                if target.to_ascii_lowercase().ends_with(" app") {
                    target.truncate(target.len() - 4);
                }
                let why = format!("Open {target}.");
                self.act(vec![Act::Open { target }], why)
            }
            // "the pull request about dark mode" may be on the screen in other
            // words: a model can tell.
            [] if shown(screen).any(|e| {
                let label = find::label(&e.name);
                label
                    .split(' ')
                    .filter(|w| w.len() > 3 && lang::plain(&want.said).split(' ').any(|s| s == *w))
                    .count()
                    >= 2
            }) =>
            {
                Out::Unknown { question: false }
            }
            // Four words or more describe a thing to look for, not a program.
            [] if want.bare.split(' ').count() >= 4 => Out::Missing(want),
            [] => Out::Lost(self.say("m.noapp", &[("x", &want.said)])),
            many => {
                let names: Vec<&str> = many.iter().take(4).map(|a| a.name.as_str()).collect();
                Out::Ask(self.say("m.choices", &[("x", &names.join(", "))]))
            }
        }
    }

    fn menu(&mut self, menu: &str, item: &str) -> Out {
        let want = name(item, self.lang);
        let holder = name(menu, self.lang);
        let screen = self.screen;
        let open: Vec<&Element> =
            find::matches(&want, shown(screen).filter(|e| e.role == Role::Item));
        if let [e] = open.as_slice() {
            return self.press(e, Vec::new(), false);
        }
        let closed = self.eyes.menu().unwrap_or_default();
        let mut found = find::matches(&want, &closed);
        if found.len() > 1 {
            let eyes = &self.eyes;
            found.retain(|e| {
                eyes.within(e).iter().any(|w| {
                    let w = find::label(w);
                    w == holder.bare
                        || lang::meanings(&w)
                            .iter()
                            .any(|m| lang::meanings(&holder.bare).contains(m))
                })
            });
        }
        if let [e] = found.as_slice() {
            return self.press(e, Vec::new(), false);
        }
        // Open the menu, then look for the command in it.
        match find::matches(
            &holder,
            shown(screen).filter(|e| e.enabled && e.role == Role::Menu),
        )
        .as_slice()
        {
            [e] => match self.press(e, Vec::new(), false) {
                Out::Act { plan, .. } => Out::Act {
                    plan,
                    then: Some(format!("press {item}")),
                },
                out => out,
            },
            _ => Out::Lost(self.say("m.nomenu", &[("x", &want.said)])),
        }
    }

    /// Whether no installed application could be listed.
    /// Whether an application goes by exactly this name.
    fn installed(&self, name: &str) -> bool {
        let mut apps = self
            .apps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        apps.get_or_insert_with(Apps::system).called(name)
    }

    fn installed_nothing(&self) -> bool {
        let mut apps = self
            .apps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        apps.get_or_insert_with(Apps::system).is_empty()
    }

    /// Whether every name in a list is an open window or an installed
    /// application.
    fn known(&self, said: &str) -> bool {
        let want = name(said, self.lang);
        if self.screen.windows.iter().any(|w| called(w, &want.bare)) {
            return true;
        }
        let found = {
            let mut apps = self
                .apps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            !apps.get_or_insert_with(Apps::system).find(&want).is_empty()
        };
        found || self.pair(said).is_some()
    }

    /// "Wi-Fi and Bluetooth" as two controls on the screen.
    fn pair_of(&self, said: &str) -> Option<(String, String)> {
        let there =
            |name_: &str| !find::matches(&name(name_, self.lang), shown(self.screen)).is_empty();
        lang::all("w.and")
            .chain(lang::all("w.join"))
            .find_map(|joint| {
                let (first, rest) = said.split_once(&format!(" {} ", joint.trim()))?;
                (there(first) && there(rest)).then(|| (first.to_string(), rest.to_string()))
            })
    }

    /// "the calculator and the terminal" as its first name and the rest.
    fn pair(&self, said: &str) -> Option<(String, String)> {
        for joint in lang::all("w.and").chain(lang::all("w.join")) {
            let bare = joint.trim();
            let joint = if bare.chars().all(|c| c.is_ascii_alphabetic()) {
                format!(" {bare} ")
            } else {
                bare.to_string()
            };
            for (at, found) in said.match_indices(&joint) {
                let first = said[..at].trim();
                let rest = said[at + found.len()..].trim();
                if !first.is_empty() && !rest.is_empty() && self.known(first) && self.known(rest) {
                    return Some((first.to_string(), rest.to_string()));
                }
            }
        }
        None
    }

    /// Several applications under one verb: the first now, the rest after.
    fn both(&mut self, said: &str) -> Out {
        let Some((first, rest)) = self.pair(said) else {
            return Out::Unknown { question: false };
        };
        match self.open(&first) {
            Out::Act { plan, .. } => Out::Act {
                plan,
                then: Some(lang::phrase(self.lang, "open", &rest)),
            },
            // The first is already in front.
            Out::Say(_) => self.open(&rest),
            out => out,
        }
    }

    /// A command of the page a browser or a folder window shows: its own
    /// button or menu item, else its shortcut where the application is one
    /// that has it. Anywhere else there is no such command.
    fn page(&mut self, what: &str) -> Out {
        let means = |e: &&Element| lang::meanings(&find::label(&e.name)).contains(&what);
        let screen = self.screen;
        let button = shown(screen)
            .filter(|e| e.enabled && e.role == Role::Button)
            .find(means);
        if let Some(e) = button {
            return self.press(e, Vec::new(), false);
        }
        let menu = self.eyes.menu().unwrap_or_default();
        if let Some(e) = menu.iter().filter(|e| e.enabled).find(means) {
            let why = format!("Choose {}.", e.name);
            return self.act(vec![Act::Press { element: e.id }], why);
        }
        let app = screen.window.as_ref().map_or("", |w| w.app.as_str());
        let low = app.to_lowercase();
        if named(&low, BROWSERS) || (what != "reload" && named(&low, FOLDERS)) {
            return self.shortcut(what);
        }
        Out::Lost(self.say("m.nocommand", &[("x", app)]))
    }

    /// A page with one search box of its own takes the search itself.
    fn search_here(&mut self, query: &str) -> Option<Out> {
        let screen = self.screen;
        let app = screen.window.as_ref()?.app.to_lowercase();
        if !named(&app, BROWSERS) {
            return None;
        }
        let fields: Vec<&Element> = shown(screen)
            .filter(|e| e.enabled && e.role == Role::Field)
            .filter(|e| {
                let label = find::label(&e.name);
                !addresses(&label) && lang::all("c.search").any(|w| label.contains(w))
                    || label.split(' ').any(|w| w == "szukaj")
            })
            .collect();
        let [e] = fields.as_slice() else {
            return None;
        };
        let acts = vec![
            Act::Reach { element: e.id },
            Act::Type { text: query.into() },
            keys(&["enter"]),
        ];
        let why = format!("Search for \"{query}\" in \"{}\".", e.name);
        Some(self.act(acts, why))
    }

    /// A window placed by the application's own command for it.
    fn place_window(&mut self, at: &str) -> Out {
        let want = name(at, self.lang);
        self.hidden(&want)
            .unwrap_or_else(|| Out::No(self.say("m.nochord", &[])))
    }

    /// The window in front, given the size asked for.
    fn size(&mut self, r: &Request, way: i32, side: Side) -> Out {
        let screen = self.screen;
        let front = screen.window.as_ref().map(|w| w.id);
        let Some(window) = screen.windows.iter().find(|w| Some(w.id) == front) else {
            return Out::Unknown { question: false };
        };
        let ask = Ask { way, side };
        let rect = sized(r.slot('v'), r.lang, ask, window.rect, screen.size);
        match rect.filter(|to| *to != window.rect) {
            Some(rect) => self.act(
                vec![Act::Place {
                    window: window.id,
                    rect,
                }],
                format!("Make {} {} by {}.", window.app, rect.w, rect.h),
            ),
            None => Out::Unknown { question: false },
        }
    }

    fn shortcut(&mut self, what: &str) -> Out {
        // Where the system moves windows by keys, no application's menu is
        // asked for the move.
        let moves = matches!(what, "maximize" | "restore" | "lefthalf" | "righthalf");
        let menu = if moves && !cfg!(target_os = "macos") {
            Vec::new()
        } else {
            self.eyes.menu().unwrap_or_default()
        };
        let means = |e: &&Element| lang::meanings(&find::label(&e.name)).contains(&what);
        let own: Vec<&Element> = menu.iter().filter(|e| e.enabled).filter(means).collect();
        if let [e] = own.as_slice() {
            let why = format!("Choose \"{}\".", e.name);
            return self.act(vec![Act::Press { element: e.id }], why);
        }
        let terminal = self
            .screen
            .window
            .as_ref()
            .is_some_and(guard::terminal_window);
        match lang::chord(what, terminal) {
            Some(chord) => {
                let why = format!("Press {}.", chord.join("+"));
                self.act(vec![Act::Keys { chord }], why)
            }
            None => Out::No(self.say("m.nochord", &[])),
        }
    }

    /// A new folder, from its button or the File menu, and its name typed
    /// where one was given.
    fn folder(&mut self, called: &str, part: &str) -> Out {
        let called = unquote(called);
        let screen = self.screen;
        let asked = lang::plain(part);
        let button = shown(screen).find(|e| {
            let label = find::label(&e.name);
            e.enabled
                && matches!(e.role, Role::Button | Role::Item)
                && (label == "new folder" || label == asked)
        });
        let mut out = match button {
            Some(e) => self.press(e, Vec::new(), false),
            None => self.menu("file", "new folder"),
        };
        if let Out::Act { plan, then } = &mut out {
            match then {
                // The menu is only opening: the whole request is read again.
                Some(next) if !called.is_empty() => *next = part.to_string(),
                None if !called.is_empty() => plan.acts.push(Act::Type {
                    text: called.into(),
                }),
                _ => {}
            }
        }
        out
    }

    /// Text looked for with the application's own find command.
    fn find_text(&mut self, text: &str) -> Out {
        let text = unquote(text);
        let terminal = self
            .screen
            .window
            .as_ref()
            .is_some_and(guard::terminal_window);
        let menu = self.eyes.menu().unwrap_or_default();
        let command = menu
            .iter()
            .filter(|e| e.enabled)
            .find(|e| super::find_command(&e.name))
            .map(|e| Act::Press { element: e.id });
        // Menus that list every command and hold no find command mean there is
        // none.
        let open = match command {
            Some(act) => Some(act),
            None if menu.is_empty() || self.screen.menus == Menus::Partial => {
                lang::chord("find", terminal).map(|chord| Act::Keys { chord })
            }
            None => None,
        };
        let Some(open) = open else {
            let app = self.screen.window.as_ref().map_or("", |w| w.app.as_str());
            return Out::Lost(self.say("m.nofind", &[("x", app)]));
        };
        let why = format!("Find \"{text}\".");
        self.act(vec![open, Act::Type { text: text.into() }], why)
    }

    /// Where a control is in its window, in words.
    fn position(&self, r: Rect) -> String {
        let window = self.screen.window.as_ref().map(|w| w.rect).unwrap_or(r);
        let third = |at: i32, from: i32, size: i32| {
            (i64::from(at - from) * 3 / i64::from(size.max(1))).clamp(0, 2)
        };
        let (x, y) = r.center();
        let row = ["m.p_top", "", "m.p_bottom"][third(y, window.y, window.h) as usize];
        let column = ["m.p_left", "", "m.p_right"][third(x, window.x, window.w) as usize];
        let words: Vec<String> = [row, column]
            .iter()
            .filter(|k| !k.is_empty())
            .map(|k| self.say(k, &[]))
            .collect();
        if words.is_empty() {
            self.say("m.p_middle", &[])
        } else {
            words.join(" ")
        }
    }

    /// One of the choices that stand alone: Small, Medium, Large.
    pub(super) fn choice(&mut self, low: &str) -> Option<Out> {
        let e = shown(self.screen)
            .find(|e| e.enabled && e.role == Role::Radio && find::label(&e.name) == low)?;
        Some(if self.eyes.on(e) == Some(true) {
            Out::Say(self.say("m.already_on", &[("x", e.name.trim())]))
        } else {
            self.press(e, Vec::new(), true)
        })
    }

    fn whereabouts(&mut self, said: &str) -> Out {
        let want = name(said, self.lang);
        let screen = self.screen;
        let found = find::matches(&want, shown(screen));
        let (title, rect) = match found.as_slice() {
            [e] => (e.name.trim().to_string(), e.rect),
            [] => {
                let words = self.eyes.words().unwrap_or_default();
                match words.iter().find(|w| find::label(&w.text) == want.bare) {
                    Some(w) => (w.text.clone(), w.rect),
                    None => return Out::Missing(want),
                }
            }
            many => return self.which(many),
        };
        let why = self.say("m.where", &[("x", &title), ("v", &self.position(rect))]);
        let (x, y) = rect.center();
        // The pointer goes there, and nothing is pressed.
        self.act(vec![Act::Move { x, y }], why)
    }

    /// The control under the pointer: the smallest one there that is not most of
    /// the window.
    fn pointed<'s>(&mut self, screen: &'s Screen) -> Option<((i32, i32), Option<&'s Element>)> {
        let (x, y) = self.eyes.pointer()?;
        let whole = screen.window.as_ref().map_or(i64::MAX, |w| area(w.rect));
        let under = screen
            .elements
            .iter()
            .filter(|e| e.showing && e.rect.holds(x, y))
            .filter(|e| e.role != Role::Other || !e.name.trim().is_empty())
            .filter(|e| area(e.rect).saturating_mul(4) < whole.saturating_mul(3))
            .min_by_key(|e| area(e.rect));
        Some(((x, y), under))
    }

    fn point(&mut self, press: bool) -> Out {
        let screen = self.screen;
        let Some(((x, y), under)) = self.pointed(screen) else {
            return Out::No(self.say("m.nopointer", &[]));
        };
        if under.is_some_and(|e| e.secret) {
            return Out::No(self.say("m.secret", &[]));
        }
        if let Some(e) = under.filter(|e| !e.name.trim().is_empty()) {
            if !press {
                let kind = if e.role == Role::Button {
                    self.say("m.role_button", &[])
                } else {
                    self.say("m.role_other", &[])
                };
                return Out::Say(self.say("m.this_is", &[("x", e.name.trim()), ("v", &kind)]));
            }
            return if e.enabled {
                self.press(e, Vec::new(), matches!(e.role, Role::Check))
            } else {
                Out::No(self.say("m.disabled", &[("x", e.name.trim())]))
            };
        }
        let words = self.eyes.words().unwrap_or_default();
        match words.iter().find(|w| w.rect.holds(x, y)) {
            Some(w) if !press => {
                Out::Say(self.say("m.says", &[("x", &place(screen)), ("v", &w.text)]))
            }
            Some(w) => {
                let why = format!("Click the words \"{}\".", w.text);
                let (x, y) = w.rect.center();
                self.act(
                    vec![Act::Click {
                        x,
                        y,
                        button: Button::Left,
                        count: 1,
                    }],
                    why,
                )
            }
            // A picture without a name: a model can be asked what it shows.
            None if !press => Out::Unknown { question: true },
            None => Out::No(self.say("m.nothing_there", &[])),
        }
    }

    /// The control chosen from those a question named, by place or number.
    fn picked(&mut self, said: &str) -> Option<Out> {
        let screen = self.screen;
        let pick = self.past.chosen(said, screen)?;
        let peers = std::mem::take(&mut self.past.asked);
        Some(self.press(pick, peers, false))
    }

    fn other(&mut self) -> Out {
        let screen = self.screen;
        let there = |id: &u64| {
            screen
                .elements
                .iter()
                .find(|e| e.id == *id && e.showing && e.enabled && !e.secret)
        };
        if let Some(done) = self.past.last.clone() {
            let chosen = done.acts.iter().find_map(|a| match a {
                Act::Press { element } => Some(*element),
                _ => None,
            });
            if let Some(at) = chosen.and_then(|c| done.peers.iter().position(|p| *p == c)) {
                let next = (1..done.peers.len())
                    .filter_map(|i| there(&done.peers[(at + i) % done.peers.len()]))
                    .next();
                if let Some(e) = next {
                    return self.press(e, done.peers.clone(), done.switch);
                }
            }
        }
        // After a question, the other one is the second.
        if let [_, second] = self.past.asked.as_slice() {
            if let Some(e) = there(second) {
                let peers = std::mem::take(&mut self.past.asked);
                return self.press(e, peers, false);
            }
        }
        Out::No(self.say("m.no_other", &[]))
    }

    fn undo(&mut self) -> Out {
        let Some(done) = self.past.last.take() else {
            return self.shortcut("undo");
        };
        let nothing = Out::No(self.say("m.nothing_to_undo", &[]));
        if done.app != self.app() {
            return nothing;
        }
        let closed =
            |chord: &[String]| matches!(chord, [m, k] if (m == "cmd" || m == "ctrl") && k == "w");
        match done.acts.as_slice() {
            [Act::Press { element }] if done.switch => {
                match self
                    .screen
                    .elements
                    .iter()
                    .find(|e| e.id == *element && e.showing && e.enabled)
                {
                    Some(e) => self.press(e, Vec::new(), true),
                    None => nothing,
                }
            }
            [Act::Scroll {
                x,
                y,
                lines,
                across,
            }] => {
                let back = Act::Scroll {
                    x: *x,
                    y: *y,
                    lines: -lines,
                    across: -across,
                };
                self.act(vec![back], "Scroll back.".into())
            }
            [Act::Keys { chord }] if closed(chord) => self.shortcut("reopentab"),
            // Typing goes back, and what went to the trash is put back. A
            // click, a key or a move has no way back.
            acts if acts.iter().any(|a| matches!(a, Act::Type { .. }))
                || find::label(&done.name).contains("trash") =>
            {
                self.shortcut("undo")
            }
            _ => nothing,
        }
    }

    fn keypad(&mut self, text: &str, joiner: Option<&str>) -> Option<Out> {
        let mut out = self.pads(&sum(text, joiner)?)?;
        // A keypad offering "Clear" still holds a number, which would be part of
        // the sum. "All Clear" is what it offers when it holds none.
        let clear = shown(self.screen).find(|e| e.enabled && find::label(&e.name) == "clear");
        if let (Some(clear), Out::Act { plan, .. }) = (clear, &mut out) {
            plan.acts.insert(0, Act::Press { element: clear.id });
            if let Some(done) = &mut self.past.last {
                done.acts.clone_from(&plan.acts);
            }
        }
        Some(out)
    }

    /// The command of this name in a menu that is not open.
    fn hidden(&mut self, want: &Name) -> Option<Out> {
        let menu = self.eyes.menu().unwrap_or_default();
        let mut found = find::matches(want, menu.iter().filter(|e| e.enabled));
        // A word that means different things in different applications.
        if lang::is("w.vague", &want.bare) {
            return None;
        }
        // A closed menu is not on the screen: its command is taken only by its
        // own name or meaning, never by a likeness.
        let meant = lang::meanings(&want.bare);
        found.retain(|e| {
            let label = find::label(&e.name);
            label == want.bare || lang::meanings(&label).iter().any(|m| meant.contains(m))
        });
        if found.is_empty() {
            // "export as PDF" is PDF under Export As: every word said is in the
            // command or the menus it is in, and the command's words were said.
            let words = |text: &str| -> Vec<String> {
                find::label(text).split(' ').map(str::to_string).collect()
            };
            let said = words(&want.bare);
            found = menu
                .iter()
                .filter(|e| e.enabled)
                .filter(|e| {
                    let own = words(&e.name);
                    let mut path = own.clone();
                    for holder in self.eyes.within(e) {
                        path.extend(words(&holder));
                    }
                    let extra = |at: usize| {
                        let w = said[at].as_str();
                        let next = said.get(at + 1);
                        let before = at.checked_sub(1).map(|i| said[i].as_str());
                        // "this file" and "the page" are what is open; "the
                        // file" is some file, and no command of this one.
                        path.iter().any(|p| p == w)
                            || lang::is("w.menus", w) && before != Some("the")
                            || lang::is("w.article", w)
                                && (w != "the" || next.is_none_or(|n| n != "file"))
                            || matches!(w, "document" | "file" | "page")
                                && (before == Some("this") || w == "page")
                    };
                    own.iter().all(|w| said.contains(w))
                        && said.len() > own.len()
                        && (0..said.len()).all(extra)
                })
                .collect();
        }
        let [e] = found.as_slice() else {
            return None;
        };
        let why = format!("Choose \"{}\".", e.name);
        Some(self.act(vec![Act::Press { element: e.id }], why))
    }

    /// The caret put in the field named; nothing is typed.
    fn caret(&mut self, said: &str) -> Out {
        let want = name(said, self.lang);
        let screen = self.screen;
        let fields: Vec<&Element> = shown(screen).filter(|e| e.enabled && field(e)).collect();
        match preferred(&want, &fields).as_slice() {
            [e] => {
                let why = format!("Go to \"{}\".", e.name);
                self.act(vec![Act::Reach { element: e.id }], why)
            }
            [] => Out::Missing(want),
            many => self.which(many),
        }
    }

    /// What is asked to be shown is on the screen: a menu or a link is opened,
    /// anything else pointed at. An application only where nothing on the
    /// screen has the name.
    fn show(&mut self, said: &str) -> Out {
        let said = said.trim_start_matches(['.', ',', ' ']);
        let low = lang::plain(said);
        let definite = low
            .split(' ')
            .next()
            .is_some_and(|first| lang::is("w.the", first));
        let want = name(said, self.lang);
        let screen = self.screen;
        let found = find::matches(&want, shown(screen));
        let named = |e: &Element| {
            let label = find::label(&e.name);
            label == want.bare || want.stem.as_ref().is_some_and(|s| label == s.bare)
        };
        match found.as_slice() {
            [e, ..] if found.iter().all(|e| !e.enabled) => {
                Out::No(self.say("m.disabled", &[("x", e.name.trim())]))
            }
            [e] if e.enabled
                && (matches!(e.role, Role::Menu | Role::Link)
                    || !definite && want.role.is_none() && named(e)) =>
            {
                self.press(e, Vec::new(), false)
            }
            [] if !definite && self.known(said) => self.open(said),
            _ => self.whereabouts(said),
        }
    }

    /// Quits an application: the one in front, or another brought there first.
    fn quit(&mut self, said: &str, whole: &str) -> Out {
        let want = name(said, self.lang);
        let front = self.screen.window.as_ref();
        if want.bare.is_empty() || front.is_some_and(|w| called(w, &want.bare)) {
            return self.shortcut("quit");
        }
        if !self.known(said) {
            // "close the panel" is a button.
            return self.named_press(whole);
        }
        match self.open(said) {
            Out::Act { plan, .. } => Out::Act {
                plan,
                then: lang::chord("quit", false).map(|c| format!("keys {}", c.join("+"))),
            },
            Out::Say(_) => self.shortcut("quit"),
            out => out,
        }
    }

    /// Each key pressed on the keypad, when every one of them is there.
    fn pads(&mut self, keys: &[String]) -> Option<Out> {
        let pressed: Option<Vec<Act>> = keys
            .iter()
            .map(|k| pad(k, &self.screen.elements).map(|e| Act::Press { element: e.id }))
            .collect();
        let why = format!("Press {}.", keys.join(" "));
        pressed.map(|acts| self.act(acts, why))
    }

    /// Requests about terminals.
    fn terminal(&mut self, request: &Request, text: &str) -> Option<Out> {
        let all = &self.screen.terminals;
        let named = |who: &str| {
            let low = lang::folded(who);
            lang::all("w.terminal").any(|w| low.contains(w))
        };
        let thought = match request.kind {
            "status" => status(all.iter().enumerate().collect()),
            "doing" => status(terminals(request.slot('x'), all)),
            "answer" => {
                let (what, answer) = (request.slot('x'), unquote(request.slot('t')));
                let asking: Vec<_> = terminals(what, all)
                    .into_iter()
                    .filter(|(_, t)| t.state == State::Asking)
                    .collect();
                match one(what, asking) {
                    Err(thought) => *thought,
                    Ok((i, t)) => match reply(t, answer) {
                        Some(acts) => into(
                            i,
                            t,
                            acts,
                            format!("Answer {} with \"{answer}\".", name_of(i, t)),
                        ),
                        None => {
                            Thought::Say(format!("{} does not offer \"{answer}\".", name_of(i, t)))
                        }
                    },
                }
            }
            "tell" => {
                let who = request.slot('x');
                match one(who, terminals(who, all)) {
                    Err(thought) => *thought,
                    Ok((i, t)) => typed(i, t, unquote(request.slot('t')), true),
                }
            }
            "run" | "write_in" if named(request.slot('f')) => {
                let who = request.slot('f');
                match one(who, terminals(who, all)) {
                    Err(thought) => *thought,
                    Ok((i, t)) => typed(i, t, unquote(request.slot('t')), request.kind == "run"),
                }
            }
            // "switch to terminal 2"; "go to X" elsewhere is not about terminals.
            "switch" if named(text) => {
                let found = terminals(request.slot('x'), all);
                if found.is_empty() {
                    return None;
                }
                match one(request.slot('x'), found) {
                    Err(thought) => *thought,
                    Ok((i, t)) => into(
                        i,
                        t,
                        vec![Act::Reach { element: t.element }],
                        format!("Switch to {}.", name_of(i, t)),
                    ),
                }
            }
            _ => return None,
        };
        Some(match thought {
            Thought::Act(plan) => Out::Act { plan, then: None },
            Thought::Say(text) => Out::Say(text),
            Thought::Ask(text) => Out::Ask(text),
        })
    }

    fn kind(&mut self, r: &Request, text: &str) -> Out {
        if let Some(out) = self.terminal(r, text) {
            return out;
        }
        let x = r.slot('x');
        let lines = lang::number(r.slot('n')).map_or(5, |n| n.clamp(1, 100));
        match r.kind {
            "press" => self.named_press(x),
            "write" | "enter" => {
                if let Some(chord) = struck(r.slot('t'), r.lang) {
                    let why = format!("Press {}.", chord.join("+"));
                    return self.act(vec![Act::Keys { chord }], why);
                }
                let what = words_of(r.slot('t'), r.lang);
                let low = lang::plain(what);
                if lang::list(r.lang, "w.draft")
                    .iter()
                    .any(|w| low == *w || low.starts_with(&format!("{w} ")))
                {
                    return Out::Unknown { question: false };
                }
                let screen = self.screen;
                let hidden =
                    |e: &Element| e.focused && (e.secret || field(e) && secretive(&e.name));
                if screen.elements.iter().any(hidden) {
                    return Out::No(self.say("m.secret", &[]));
                }
                // "type in the address bar" says where, and nothing to type.
                if let Some(into) = what
                    .strip_prefix("in ")
                    .or_else(|| what.strip_prefix("into "))
                {
                    let want = name(into, self.lang);
                    if want.role == Some("field") || addresses(&want.bare) {
                        return self.caret(into);
                    }
                }
                let mut acts = vec![Act::Type { text: what.into() }];
                // With the keyboard nowhere and one field to take it, that
                // field is reached first.
                let fields: Vec<&Element> = screen
                    .elements
                    .iter()
                    .filter(|e| e.role == Role::Field)
                    .collect();
                if let [e] = fields.as_slice() {
                    let open = e.showing && e.enabled && !e.secret && !secretive(&e.name);
                    if open && !screen.elements.iter().any(|x| x.focused) {
                        acts.insert(0, Act::Reach { element: e.id });
                    }
                }
                self.act(acts, format!("Type \"{what}\"."))
            }
            "seek" if lang::home(&name(r.slot('f'), r.lang).bare).is_some() => {
                let site = name(r.slot('f'), r.lang).bare;
                let query = unquote(r.slot('t'));
                match lang::search_on(&site, query) {
                    Some(target) => self.act(
                        vec![Act::Open { target }],
                        format!("Search {site} for \"{query}\"."),
                    ),
                    None => Out::Unknown { question: false },
                }
            }
            "write_in" | "seek" => match self.write(r.slot('f'), r.slot('t'), false) {
                // "type I live in Paris": no such field, so it is all text.
                Out::Missing(want)
                    if want.role.is_none()
                        && self
                            .screen
                            .elements
                            .iter()
                            .any(|e| e.focused && field(e) && !e.secret) =>
                {
                    let all = match text.split_once(' ') {
                        Some((_, rest)) => unquote(rest),
                        None => text,
                    };
                    self.act(
                        vec![Act::Type { text: all.into() }],
                        format!("Type \"{all}\"."),
                    )
                }
                out => out,
            },
            "set" => self.set(r.slot('f'), r.slot('v')),
            "newfolder" => self.folder(r.slot('t'), text),
            "letter" => self.letter(r.slot('f'), r.slot('v')),
            "on" => self.switch(x, true),
            "off" => self.switch(x, false),
            "up" => self.scroll(true, lines),
            "down" => self.scroll(false, lines),
            "more" => self.scroll(false, 15),
            "rise" => self.scroll(true, 15),
            "show" => self.show(x),
            "caret" => self.caret(x),
            "compose" => self.named_press("compose"),
            "place" => self.place_window(x),
            "center" => self.place_window("center"),
            "size" => self.size(r, 0, Side::Both),
            "shrink" => self.size(r, -1, Side::Both),
            "grow" => self.size(r, 1, Side::Both),
            "narrow" => self.size(r, -1, Side::Wide),
            "widen" => self.size(r, 1, Side::Wide),
            "clear" => {
                let key = ["all clear", "clear", "c", "ac"].iter().find_map(|k| {
                    shown(self.screen).find(|e| e.enabled && find::label(&e.name) == *k)
                });
                match key {
                    Some(e) => self.press(e, Vec::new(), false),
                    None => self.act(vec![keys(&["escape"])], "Clear.".into()),
                }
            }
            "quit" => self.quit(x, text),
            "open" => self.open(x),
            "switch" => {
                let want = name(x, self.lang);
                if want.role == Some("field") {
                    return self.caret(x);
                }
                let windows: Vec<_> = self
                    .screen
                    .windows
                    .iter()
                    .filter(|w| w.pid != std::process::id() && called(w, &want.bare))
                    .collect();
                match windows.as_slice() {
                    [w] => self.act(
                        vec![Act::Focus { window: w.id }],
                        format!("Switch to {}.", w.app),
                    ),
                    _ => self.open(x),
                }
            }
            "menu" => self.menu(r.slot('m'), x),
            "find_text" => self.find_text(r.slot('t')),
            "web" => {
                let mut query = unquote(r.slot('t'));
                for article in ["a ", "an "] {
                    query = query.strip_prefix(article).unwrap_or(query);
                }
                let low = lang::plain(text);
                let online = lang::all("w.online").any(|w| low.contains(w));
                for suffix in lang::all("w.online") {
                    if let Some(rest) = query.strip_suffix(suffix) {
                        query = rest.trim_end();
                    }
                }
                let asked = lang::plain(query);
                // A label longer than the words asked for is not compared.
                let linked = shown(self.screen).find(|e| {
                    e.role == Role::Link
                        && e.name.len() <= asked.len() + 4
                        && find::label(&e.name) == asked
                });
                if let Some(e) = linked {
                    return self.press(e, Vec::new(), false);
                }
                if let Some(out) = self.search_here(query).filter(|_| !online) {
                    return out;
                }
                let target = lang::search(query);
                self.act(
                    vec![Act::Open { target }],
                    format!("Search the web for \"{query}\"."),
                )
            }
            "screen" => Out::Unknown { question: true },
            "state" => {
                let want = name(x, self.lang);
                let screen = self.screen;
                let found = find::matches(&want, shown(screen));
                match found.iter().find_map(|e| Some((e, self.eyes.on(e)?))) {
                    Some((e, on)) => {
                        let key = if on { "m.is_on" } else { "m.is_off" };
                        Out::Say(self.say(key, &[("x", e.name.trim())]))
                    }
                    None => match found.first() {
                        Some(e) => Out::Lost(self.say("m.noswitch", &[("x", e.name.trim())])),
                        None => Out::Missing(want),
                    },
                }
            }
            "reply" => Out::Unknown { question: false },
            "closein" => {
                let low = lang::plain(x);
                let front = self.screen.window.as_ref();
                if front.is_some_and(|w| called(w, &name(x, self.lang).bare))
                    || lang::is("w.demonstrative", &low)
                    || lang::is("w.article", &low)
                {
                    self.shortcut("closewindow")
                } else {
                    self.named_press(text)
                }
            }
            "reads" => {
                let want = name(x, self.lang);
                if self.secret(&want) {
                    return Out::No(self.say("m.secret", &[]));
                }
                // "read me my notes" asks to be told what is there; "read
                // more" is something to press.
                let mine = lang::plain(text).split(' ').any(|w| lang::is("w.mine", w));
                if mine {
                    return Out::Unknown { question: true };
                }
                let screen = self.screen;
                match find::matches(&want, shown(screen)).as_slice() {
                    [e] => {
                        let value = e.value.clone().unwrap_or_else(|| e.name.clone());
                        let value: String = value.chars().take(500).collect();
                        Out::Say(self.say("m.says", &[("x", e.name.trim()), ("v", &value)]))
                    }
                    [] => Out::Unknown { question: false },
                    many => self.which(many),
                }
            }
            "where" => self.whereabouts(x),
            "pointpress" => self.point(true),
            "pointwhat" => self.point(false),
            "undo" => self.undo(),
            "other" => self.other(),
            "again" => match self.past.last.clone().map(|d| d.acts) {
                Some(acts) if matches!(acts.as_slice(), [Act::Scroll { .. }]) => {
                    self.act(acts, "Scroll again.".into())
                }
                _ => Out::Unknown { question: false },
            },
            "actually" => match self.picked(x) {
                Some(out) => out,
                None => match lang::read(x) {
                    Some(inner) if inner.kind != "actually" => {
                        self.lang = inner.lang;
                        self.kind(&inner, x)
                    }
                    // The verb stays; the name changes.
                    _ => self.named_press(x),
                },
            },
            "pick" => match self.picked(x) {
                Some(out) => out,
                None => self.bare(text),
            },
            "ask" => Out::Unknown { question: true },
            "sum_add" => self
                .keypad(x, Some("+"))
                .unwrap_or(Out::Unknown { question: false }),
            "sum_multiply" => self
                .keypad(x, Some("*"))
                .unwrap_or(Out::Unknown { question: false }),
            "sum" => self
                .keypad(x, None)
                .or_else(|| worth(x).map(Out::Say))
                .unwrap_or(Out::Unknown { question: true }),
            "undo_key" => self.shortcut("undo"),
            what @ ("back" | "forward" | "reload") => self.page(what),
            // Every other kind is a shortcut by its own name, unless the
            // application has a button of exactly the words said.
            what => {
                let bare = |words: &str| {
                    words
                        .split(' ')
                        .filter(|w| !matches!(*w, "the" | "this" | "a"))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                let said = bare(&lang::plain(text));
                let own = shown(self.screen).find(|e| {
                    e.enabled && e.role == Role::Button && bare(&find::label(&e.name)) == said
                });
                match own {
                    Some(e) => self.press(e, Vec::new(), false),
                    None => self.shortcut(what),
                }
            }
        }
    }

    /// A label said on its own.
    fn bare(&mut self, text: &str) -> Out {
        if let Some(out) = self.picked(text) {
            return out;
        }
        // Only where a field of that name is here.
        if let Some((what, field_name)) = lang::into_field(text) {
            let want = name(field_name, self.lang);
            let fields: Vec<&Element> = shown(self.screen).filter(|e| field(e)).collect();
            return if preferred(&want, &fields).is_empty() {
                Out::Missing(want)
            } else {
                self.write(field_name, what, false)
            };
        }
        // "continue?" asks about a button; it does not press it.
        if lang::asks(text) {
            let want = name(&lang::trimmed(text), self.lang);
            if want.said.len() < text.len() {
                if let Some(out) = self.hidden(&want) {
                    return out;
                }
            }
            return Out::Unknown { question: true };
        }
        // "openfoobar.com" on its own may be a verb that lost its space.
        let low = text.to_ascii_lowercase();
        let glued = (low.starts_with("open") || low.starts_with("visit"))
            && !["openai.", "opentable.", "open."]
                .iter()
                .any(|own| low.starts_with(own));
        if let Some(target) = address(text) {
            // Which was meant is asked, not guessed.
            if glued && !low.contains("://") {
                let site = if low.starts_with("visit") { 5 } else { 4 };
                // A host name reads the same in any case.
                return Out::Ask(self.say("m.address", &[("x", &text[site..]), ("v", &low)]));
            }
            let why = format!("Open {target}.");
            return self.act(vec![Act::Open { target }], why);
        }
        let want = name(
            &lang::trimmed(text.trim_end_matches(['?', '？'])),
            self.lang,
        );
        let screen = self.screen;
        let found: Vec<&Element> = find::matches(&want, shown(screen).filter(|e| e.enabled))
            .into_iter()
            .filter(|e| {
                let have = find::label(&e.name);
                have == want.bare || have == lang::plain(text)
            })
            .collect();
        match found.as_slice() {
            [e] => self.press(e, Vec::new(), false),
            [] => self
                .hidden(&want)
                // A banner's answer is often drawn and not a control.
                .or_else(|| {
                    lang::is("w.consent", &lang::plain(text))
                        .then(|| self.worded(&want))
                        .flatten()
                })
                .unwrap_or(Out::Unknown { question: false }),
            many => self.which(many),
        }
    }

    /// A request that names a window: done there, after it is brought to the
    /// front.
    fn elsewhere(&mut self, part: &str) -> Option<Out> {
        let screen = self.screen;
        let names: Vec<(String, &crate::Window)> = screen
            .windows
            .iter()
            .filter(|w| w.pid != std::process::id())
            .flat_map(|w| [(lang::plain(&w.app), w), (lang::plain(&w.title), w)])
            .collect();
        let (name, rest, tongue) = lang::inside(part, names.iter().map(|(n, _)| n.as_str()))?;
        lang::read(&rest)?;
        let (_, window) = names.iter().find(|(n, _)| *n == name)?;
        self.lang = tongue;
        if screen.window.as_ref().is_some_and(|w| w.id == window.id) {
            return Some(self.stated(&rest));
        }
        let why = format!("Switch to {}.", window.app);
        Some(
            match self.act(vec![Act::Focus { window: window.id }], why) {
                Out::Act { plan, .. } => Out::Act {
                    plan,
                    then: Some(rest),
                },
                out => out,
            },
        )
    }

    /// What the rules make of one part: what it says, and failing that what it
    /// does to a thing, points back at or implies.
    pub fn read(&mut self, part: &str) -> Out {
        let meant = super::deed::meant(part);
        let part = meant.as_deref().unwrap_or(part);
        self.past.hear(part);
        // "Set a reminder to buy milk" says more of a reminder than of setting.
        let said = lang::read(part).map_or(usize::MAX, |r| r.weight);
        if let Some(deed) = lang::deed(part).filter(|d| d.weight > said) {
            // "Write the build is done" is to be written, where no such thing
            // is on a list here.
            let here = deed.kind == "did";
            let out = self
                .deed(part)
                .or_else(|| (!here).then(|| self.away(part)).flatten());
            if let Some(out) = out {
                return out;
            }
        }
        let out = self.stated(part);
        match out {
            Out::Unknown { .. } | Out::Missing(_) | Out::Ask(_) | Out::Twins(..)
                if self.row(part).is_some() =>
            {
                self.row(part).unwrap_or(out)
            }
            Out::Unknown { question: true } => self
                .referred(part)
                .or_else(|| {
                    lang::deed(part)
                        .filter(|d| matches!(d.kind, "time" | "recall" | "phone" | "address"))
                        .and_then(|_| self.deed(part).or_else(|| self.away(part)))
                })
                .unwrap_or(out),
            Out::Unknown { question: false } | Out::Missing(_) | Out::Lost(_) => self
                .deed(part)
                .or_else(|| self.referred(part))
                .or_else(|| self.implied(part))
                .or_else(|| self.away(part))
                .unwrap_or(out),
            // Looking in the page is not looking for a letter or a meeting.
            _ if lang::read(part).is_some_and(|r| r.kind == "find_text") => {
                self.implied(part).unwrap_or(out)
            }
            out => out,
        }
    }

    pub(super) fn stated(&mut self, part: &str) -> Out {
        if let Some(out) = self.elsewhere(part) {
            return out;
        }
        match lang::read(part) {
            Some(request) => {
                self.lang = request.lang;
                // "did it open?" is worded like a command and is not one.
                if !matches!(
                    request.kind,
                    "ask"
                        | "sum"
                        | "sum_add"
                        | "sum_multiply"
                        | "screen"
                        | "state"
                        | "reads"
                        | "where"
                        | "pointwhat"
                        | "status"
                        | "doing"
                        | "pick"
                        | "answer"
                ) && lang::asks(part)
                {
                    return Out::Unknown { question: true };
                }
                self.kind(&request, sentence(part))
            }
            None => {
                self.lang = lang::guess(part);
                self.bare(sentence(part))
            }
        }
    }
}
