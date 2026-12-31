//! What is done to a person's own things: a letter, a note, a file, a contact.
//! The thing is known by the words that are its own. It is chosen first, then
//! the control that does the deed is pressed. A new one is filled in and kept.

use super::find::{self, name, near};
use super::lang::{self, plain, Request};
use super::refer::{
    any, heads, holds, home, starts, Home, CALENDAR, CONTACTS, FILES, HOMES, MAIL, MESSAGES, NOTES,
    REMINDERS, SETTINGS, WALLET,
};
use super::rules::{field, keys, shown, Aim, Cx, Out};
use crate::{Act, Element, Role};

/// A field a new thing has, by the list of its labels, and what goes in it.
type Entry<'a> = (&'static str, &'a str);

fn wide(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(|c| c >= '\u{3400}')
}

/// Every word for a kind of thing.
fn kinds() -> impl Iterator<Item = &'static str> {
    HOMES
        .iter()
        .flat_map(|(cue, _)| lang::all(cue))
        .chain(lang::all("w.kind"))
}

/// `text` without `phrase`, where it stands as words.
fn without(text: &str, phrase: &str) -> String {
    if wide(phrase) {
        return text.replace(phrase, " ");
    }
    format!(" {text} ")
        .replace(&format!(" {phrase} "), " ")
        .trim()
        .to_string()
}

/// The words said of a thing: what it is called, and what kind it is.
fn own(said: &str) -> Vec<String> {
    let mut text = plain(said).replace([',', '，', '、'], " ");
    // Several words for one kind, and those of a script without spaces.
    let whole = |w: &&str| w.contains(' ') || wide(w);
    for word in kinds()
        .chain(lang::all("w.glue"))
        .chain(lang::all("w.mine"))
        .chain(lang::all("w.please"))
        .filter(whole)
    {
        text = without(&text, word);
    }
    fn strip_elision(mut w: &str) -> &str {
        while let Some(rest) = ["qu'", "l'", "d'", "j'", "n'", "s'", "c'", "m'", "t'"]
            .iter()
            .find_map(|p| w.strip_prefix(p))
        {
            w = rest;
        }
        w
    }
    text.split_whitespace()
        .map(|w| w.strip_suffix("'s").or(w.strip_suffix("’s")).unwrap_or(w))
        .map(strip_elision)
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| {
            !w.is_empty()
                && !lang::is("w.article", w)
                && !lang::is("w.glue", w)
                && !lang::is("w.mine", w)
                && !lang::is("w.please", w)
        })
        .map(str::to_string)
        .collect()
}

/// Whether the words hold a file's name: "budget.xlsx", not "weather.gov".
fn filed(said: &str) -> bool {
    const KINDS: &[&str] = &[
        "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "txt", "md", "csv", "json",
        "png", "jpg", "jpeg", "gif", "svg", "heic", "mp3", "wav", "mp4", "mov", "zip", "tar", "gz",
    ];
    let kind = |w: &str| Some(plain(w.rsplit_once('.').filter(|(n, _)| !n.is_empty())?.1));
    said.split_whitespace()
        .filter_map(kind)
        .any(|k| KINDS.contains(&k.as_str()))
}

/// Whether a word of a label is the one said, or that word with an ending.
fn alike(label: &str, said: &str) -> bool {
    let (l, s) = (label.chars().count(), said.chars().count());
    near(label, said)
        || l.min(s) >= 4
            && l.abs_diff(s) <= 3
            && (label.starts_with(said) || said.starts_with(label))
}

/// How many of the words the label holds. The rest may only say what kind of
/// thing it is, and something held has to be its own. `strange` are kinds the
/// label can not be of.
fn held(label: &str, own: &[String], strange: &[&str]) -> Option<usize> {
    let has: Vec<&str> = label
        .split(' ')
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .chain(label.split(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    let holds = |w: &str| has.iter().any(|h| alike(h, w)) || wide(w) && label.contains(w);
    let kind = |w: &str| kinds().any(|k| k == w);
    let (here, rest): (Vec<&str>, Vec<&str>) =
        own.iter().map(String::as_str).partition(|w| holds(w));
    let its = here.iter().any(|w| !kind(w)) || rest.is_empty() && !here.is_empty();
    let said = |w: &str| kind(w) && !strange.contains(&w);
    (its && rest.into_iter().all(said)).then_some(here.len())
}

/// "old.zip and photo.jpg": the first, and the rest.
fn halves(said: &str) -> Option<(&str, &str)> {
    lang::all("w.and")
        .filter_map(|joint| {
            let joint = joint.trim();
            let at = said.match_indices(joint).map(|(at, _)| at).find(|&at| {
                let after = &said[at + joint.len()..];
                joint.chars().any(|c| !c.is_alphabetic())
                    || wide(joint)
                    || said[..at].ends_with(' ') && after.starts_with(' ')
            })?;
            let (a, b) = (said[..at].trim(), said[at + joint.len()..].trim());
            let b = lang::all("w.and")
                .find_map(|j| b.strip_prefix(j).filter(|r| r.starts_with(' ')))
                .unwrap_or(b)
                .trim();
            (!a.is_empty() && !b.is_empty() && joint != ".").then_some((at, a, b))
        })
        .min_by_key(|(at, ..)| *at)
        .map(|(_, a, b)| (a, b))
}

/// Whether the label says the deed and nothing but the kind of thing it is
/// done to: "Delete", "Delete note", "Move to trash", not "Delete account".
fn does(label: &str, deed: &str) -> bool {
    let verbs: Vec<&str> = lang::all(&format!("c.{deed}")).collect();
    verbs.into_iter().any(|verb| {
        label == verb
            || (holds(label, verb) || wide(verb) && label.contains(verb)) && {
                let mut rest = without(label, verb);
                for kind in kinds().filter(|k| label.contains(k)) {
                    rest = without(&rest, kind);
                }
                rest.split_whitespace().all(|w| lang::is("w.article", w))
            }
    })
}

/// A row of a list, or what a page lists as links.
fn row(e: &Element) -> bool {
    matches!(e.role, Role::Item | Role::Link)
}

/// Whether the words are a time a field can take: figures, and no day.
fn clock(said: &str) -> bool {
    let word: String = said.chars().filter(|c| c.is_alphabetic()).collect();
    said.chars().any(|c| c.is_ascii_digit())
        && matches!(word.to_ascii_lowercase().as_str(), "" | "am" | "pm" | "h")
}

/// "I can't make the yoga tomorrow, delete it": what it is said of is deleted.
pub(super) fn meant(part: &str) -> Option<String> {
    let (about, ask) = part.split_once([',', '，'])?;
    let request = lang::deed(ask)?;
    let it = request.slot('x');
    if !lang::is("w.back", &plain(it)) {
        return None;
    }
    let low = lang::folded(about);
    let lead = lang::all("w.excuse").find(|w| {
        low.strip_prefix(*w)
            .is_some_and(|r| r.starts_with(' ') || wide(w))
    })?;
    let thing: String = about.chars().skip(lead.chars().count()).collect();
    Some(ask.trim().replacen(it, thing.trim(), 1))
}

/// Whether "it is done" may be said of a thing on a list: not of "the build",
/// nor in "tell me when it is done".
fn chore(said: &str) -> bool {
    let low = plain(said);
    !["w.definite", "w.demonstrative", "w.back", "w.asks"]
        .iter()
        .any(|list| starts(&low, list))
        && !any(&low, "w.when")
}

/// "Open Bluetooth settings" are those of Bluetooth; "open settings", of
/// nothing.
fn subject(said: &str) -> &str {
    if lang::is("w.upon", &plain(said)) {
        return "";
    }
    said.split_once(' ')
        .filter(|(verb, _)| lang::is("w.upon", &plain(verb)))
        .map_or(said, |(_, rest)| rest)
}

/// Whether what is spoken of is written down: a note or a list.
fn sheet(low: &str) -> bool {
    any(low, "w.in_notes") || any(low, "w.sheet")
}

/// Whether the words name a day a thing is on.
fn dated(low: &str) -> bool {
    any(low, "w.dated") || lang::all("w.day").any(|w| low.ends_with(w) && holds(low, w))
}

impl Cx<'_> {
    /// What the request asks done to a thing that is here.
    pub(super) fn deed(&mut self, part: &str) -> Option<Out> {
        let aim = self.past.aim.take();
        let Some(r) = lang::deed(part) else {
            return self.excused(part);
        };
        let tongue = std::mem::replace(&mut self.lang, r.lang);
        let x = r.slot('x');
        let out = match r.kind {
            "tick" => self.tick(x, true, part),
            "untick" => self.tick(x, false, part),
            "did" => chore(x).then(|| self.tick(x, true, part)).flatten(),
            "phone" => self.detail(x, "w.field_phone", part),
            "address" => self.detail(x, "w.field_email", part),
            "size" if self.fronts(SETTINGS) => self.choice(&plain(x)),
            "size" => None,
            "card" => self.reveal(x, part, aim),
            "show" => self.reveal(x, part, aim),
            "on" => self.flip(x, true),
            "off" => self.flip(x, false),
            "append" => self.append(&r, part, aim),
            "settings" => self.setting(subject(x)),
            "remind" | "event" | "mail" | "draft" | "contact" => self.fill(&r, part, aim),
            "time" => self.time(x, part, aim),
            "recall" => self.recall(x, part, aim),
            "cancel" if !self.booked(part) => None,
            "cancel" => self.treat("delete", x, part, aim),
            "delete" if !r.slot('m').is_empty() => {
                self.treat("delete", &format!("{x} {}", r.slot('m')), part, aim)
            }
            // Done to everything here, so nothing is chosen first.
            "read" => self.doer("read").map(|e| self.press(&e, Vec::new(), false)),
            verb => self.treat(verb, x, part, aim),
        };
        if out.is_none() {
            self.lang = tongue;
        }
        out
    }

    /// Whether something in a calendar is spoken of.
    fn booked(&self, part: &str) -> bool {
        let low = plain(part);
        self.fronts(CALENDAR) || any(&low, CALENDAR.0) || dated(&low)
    }

    /// Where what is asked would be done, when it is not here: another
    /// application, or further down this one.
    pub(super) fn away(&mut self, part: &str) -> Option<Out> {
        let request = lang::deed(part)
            .or_else(|| lang::read(part).filter(|r| matches!(r.kind, "on" | "off" | "set")))?;
        let low = plain(part);
        let x = match request.kind {
            "set" => request.slot('f'),
            "settings" => subject(request.slot('x')),
            _ => request.slot('x'),
        };
        let named = own(x).iter().any(|w| !kinds().any(|k| k == w.as_str()));
        let plain_x = plain(x);
        // Demonstratives ("abre este correo"), ordinals ("otwórz ostatnią wiadomość"),
        // or spatial arrangements ("show safari next to notes") point at something
        // already on the screen rather than opening an implied app.
        let deictic = request.kind == "show"
            && (plain_x.contains(" next to ")
                || plain_x.contains(" beside ")
                || plain_x.split(' ').any(|w| {
                    lang::is("w.demonstrative", w) || lang::is("w.ord", w) || lang::is("w.last", w)
                }));
        if deictic {
            return None;
        }
        let home: Option<Home> = match request.kind {
            "tick" | "untick" | "remind" => Some(REMINDERS),
            "did" => chore(x).then_some(REMINDERS),
            "phone" | "address" | "card" | "contact" => Some(CONTACTS),
            "time" => self.booked(part).then_some(CALENDAR),
            "recall" => (named && sheet(&plain_x)).then_some(NOTES),
            "size" => Some(SETTINGS),
            "event" => Some(CALENDAR),
            "cancel" => self.booked(part).then_some(CALENDAR),
            "mail" | "draft" => Some(MAIL),
            "pay" => Some(WALLET),
            "settings" => (!x.is_empty()).then_some(SETTINGS),
            "on" | "off" => {
                (self.fronts(SETTINGS) || any(&low, SETTINGS.0)).then_some(SETTINGS)
            }
            "set" => (!self.fronts(SETTINGS) && any(&low, SETTINGS.0)).then_some(SETTINGS),
            "archive" => heads(&low)
                .first()
                .and_then(|head| home(head))
                .or(Some(MAIL)),
            _ => home(&low)
                .or_else(|| filed(x).then_some(FILES))
                .or_else(|| dated(&low).then_some(CALENDAR)),
        };
        // An application no rule knows may have messages of its own.
        let home = match home {
            Some(MESSAGES) if !self.housed() => None,
            home => home,
        };
        let sought = || named.then(|| Out::Missing(name(x, request.lang)));
        match home {
            Some(home) if self.fronts(home) => sought(),
            Some(home) => self.go(home, part),
            // "Tom's card" is a thing of the list in front, not a program.
            None if request.kind == "show" && lang::all("w.kind").any(|k| holds(&low, k)) => {
                sought()
            }
            None => None,
        }
    }

    /// Whether what is in front is an application whose things are known.
    fn housed(&self) -> bool {
        let app = self.screen.window.as_ref().map(|w| plain(&w.app));
        HOMES.iter().any(|home| self.fronts(*home))
            || app.is_some_and(|app| !lang::meanings(&app).is_empty())
    }

    /// Says the line of the calendar the thing is on, which gives its time.
    fn time(&mut self, said: &str, part: &str, aim: Option<Aim>) -> Option<Out> {
        if !self.fronts(CALENDAR) {
            return None;
        }
        let under = match aim {
            Some(Aim::Under(tab)) => Some(tab),
            _ => None,
        };
        match self.things(said, row, under.as_deref()) {
            Some((found, None)) => {
                let lines: Vec<&str> = found.iter().map(|e| e.name.trim()).collect();
                Some(Out::Say(lines.join(", ")))
            }
            Some(_) => None,
            None if under.is_none() => self.under(said, part),
            None => None,
        }
    }

    /// Says what a note holds, once it is open.
    fn recall(&mut self, said: &str, part: &str, aim: Option<Aim>) -> Option<Out> {
        if !self.fronts(NOTES) || !sheet(&plain(said)) {
            return None;
        }
        if !matches!(aim, Some(Aim::Thing { .. })) {
            return self.choose(said, part, None);
        }
        match self.sheets().as_slice() {
            [e] => {
                let text = e.value.as_deref().unwrap_or_default().trim();
                Some(Out::Say(text.replace('\n', ", ")))
            }
            _ => None,
        }
    }

    /// The fields that can be written in, and not to search.
    fn sheets(&self) -> Vec<&Element> {
        shown(self.screen)
            .filter(|e| e.enabled && e.role == Role::Field)
            .filter(|e| {
                let label = find::label(&e.name);
                !lang::all("c.search").any(|w| holds(&label, w))
            })
            .collect()
    }

    /// Says what a person's card gives, once it is open.
    fn detail(&mut self, said: &str, list: &str, part: &str) -> Option<Out> {
        if !self.fronts(CONTACTS) {
            return None;
        }
        let own = own(said);
        let open = shown(self.screen)
            .any(|e| e.role == Role::Text && held(&find::label(&e.name), &own, &[]).is_some());
        let value = shown(self.screen)
            .find(|e| lang::is(list, &find::label(&e.name)))
            .and_then(|e| e.value.as_deref())
            .map(str::trim)
            .filter(|v| open && !v.is_empty());
        if let Some(value) = value {
            return Some(Out::Say(format!("{}: {value}", said.trim())));
        }
        match self.things(said, row, None)? {
            (found, None) => match found.as_slice() {
                [e] => Some(then(
                    self.press(e, Vec::new(), false),
                    Some(part.to_string()),
                )),
                many => Some(self.which(&many.iter().collect::<Vec<_>>())),
            },
            _ => None,
        }
    }

    /// "Zoom in, I can't read this": the reason asks for nothing.
    fn excused(&mut self, part: &str) -> Option<Out> {
        let (head, reason) = part.split_once(',')?;
        if !starts(&plain(reason), "w.reason")
            || lang::read(head).is_none_or(|r| lang::literal(r.kind))
        {
            return None;
        }
        match self.stated(head) {
            out @ (Out::Act { .. } | Out::Say(_)) => Some(out),
            _ => None,
        }
    }

    /// The controls of a kind that the words name, and what is named after
    /// them where several are: the first of them alone is looked for then.
    /// `under` is a tab already gone to, whose name says nothing more.
    fn things(
        &self,
        said: &str,
        kind: fn(&Element) -> bool,
        under: Option<&str>,
    ) -> Option<(Vec<Element>, Option<String>)> {
        // A message is not to be found among contacts, nor a file in a note.
        let known = HOMES.iter().any(|home| self.fronts(*home));
        let strange = |w: &&str| {
            let mut homes = HOMES.iter().filter(|(cue, _)| lang::is(cue, w)).peekable();
            known && homes.peek().is_some() && !homes.any(|home| self.fronts(*home))
        };
        let find = |said: &str| {
            let mut own = own(said);
            own.retain(|w| Some(w.as_str()) != under);
            let strange: Vec<&str> = own.iter().map(String::as_str).filter(strange).collect();
            let mut found: Vec<(usize, &Element)> = shown(self.screen)
                .filter(|e| e.enabled && kind(e))
                .filter_map(|e| Some((held(&find::label(&e.name), &own, &strange)?, e)))
                .collect();
            let best = found.iter().map(|(n, _)| *n).max()?;
            found.retain(|(n, _)| *n == best);
            // The one called just that, of several that hold the words.
            let whole = own.join(" ");
            if let Some(e) = found
                .iter()
                .copied()
                .find(|(_, e)| find::label(&e.name) == whole)
            {
                found = vec![e];
            }
            let one = |(_, outer): &&(usize, &Element)| {
                !found.iter().any(|(_, inner)| find::wraps(outer, inner))
            };
            Some(
                found
                    .iter()
                    .filter(one)
                    .map(|(_, e)| (*e).clone())
                    .collect::<Vec<_>>(),
            )
        };
        if let Some(found) = find(said) {
            return Some((found, None));
        }
        let (first, rest) = halves(said)?;
        Some((find(first)?, Some(rest.to_string())))
    }

    /// "The gym tomorrow" is under the tab Tomorrow.
    fn under(&mut self, said: &str, part: &str) -> Option<Out> {
        let own = own(said);
        let tab = shown(self.screen)
            .filter(|e| e.enabled && e.role == Role::Tab)
            .find(|e| own.contains(&find::label(&e.name)))?
            .clone();
        let name = find::label(&tab.name);
        let more = own
            .iter()
            .any(|w| *w != name && !kinds().any(|k| k == w.as_str()));
        let out = self.press(&tab, Vec::new(), false);
        if !more {
            return Some(out);
        }
        self.past.aim = Some(Aim::Under(name));
        Some(then(out, Some(part.to_string())))
    }

    /// The control that does the deed to what is chosen, on the screen or in a
    /// closed menu.
    fn doer(&mut self, deed: &str) -> Option<Element> {
        let does = |e: &&Element| {
            let label = find::label(&e.name);
            // The Trash in a list of places is not a command.
            let place = matches!(e.role, Role::Item | Role::Tab | Role::Link)
                && lang::is("w.place", &label);
            e.enabled
                && !place
                && !matches!(e.role, Role::Text | Role::Field | Role::Check | Role::Radio)
                && does(&label, deed)
        };
        let here: Vec<&Element> = shown(self.screen).filter(does).collect();
        match here.as_slice() {
            [e] => return Some((*e).clone()),
            [] => {}
            _ => return None,
        }
        let menu = self.eyes.menu().unwrap_or_default();
        let found: Vec<&Element> = menu.iter().filter(does).collect();
        match found.as_slice() {
            [e] => Some((*e).clone()),
            _ => None,
        }
    }

    /// Chooses the thing, then does the deed to it.
    fn treat(&mut self, deed: &str, said: &str, part: &str, aim: Option<Aim>) -> Option<Out> {
        let under = match aim {
            Some(Aim::Thing { name, rest, deep }) => {
                return self.does(deed, part, name, rest, deep)
            }
            Some(Aim::Under(tab)) => Some(tab),
            _ => None,
        };
        self.choose(said, part, under)
    }

    /// Chooses the thing named; what is done to it follows.
    fn choose(&mut self, said: &str, part: &str, under: Option<String>) -> Option<Out> {
        let Some((found, rest)) = self.things(said, row, under.as_deref()) else {
            return if under.is_none() {
                self.under(said, part)
            } else {
                None
            };
        };
        let [e] = found.as_slice() else {
            return None;
        };
        let out = self.press(e, Vec::new(), false);
        self.past.aim = Some(Aim::Thing {
            name: e.name.trim().to_string(),
            rest: rest.map(|rest| part.replacen(said, &rest, 1)),
            deep: false,
        });
        Some(then(out, Some(part.to_string())))
    }

    /// Does the deed to what was just chosen.
    fn does(
        &mut self,
        deed: &str,
        part: &str,
        name: String,
        rest: Option<String>,
        deep: bool,
    ) -> Option<Out> {
        if let Some(e) = self.doer(deed) {
            let mut out = self.press(&e, Vec::new(), false);
            if let Out::Act { plan, then } = &mut out {
                plan.why = format!("Press \"{}\" for \"{name}\".", e.name.trim());
                *then = rest;
            }
            return Some(out);
        }
        // It may be behind "More actions".
        let more = shown(self.screen)
            .find(|e| {
                e.enabled
                    && matches!(e.role, Role::Button | Role::Menu)
                    && lang::meanings(&find::label(&e.name)).contains(&"menu")
            })
            .filter(|_| !deep)?
            .clone();
        let out = self.press(&more, Vec::new(), false);
        self.past.aim = Some(Aim::Thing {
            name,
            rest,
            deep: true,
        });
        Some(then(out, Some(part.to_string())))
    }

    /// Writes at the end of a note or a list.
    fn append(&mut self, r: &Request, part: &str, aim: Option<Aim>) -> Option<Out> {
        let (text, x) = (r.slot('t'), r.slot('x'));
        let low = plain(x);
        // "Open the gift list and add olives": to the list just opened.
        let open = (lang::is("w.back", &low) || low.is_empty() && home(&plain(text)).is_none())
            && sheet(&plain(self.past.before()));
        if !open && !matches!(aim, Some(Aim::Thing { .. })) {
            let under = match aim {
                Some(Aim::Under(tab)) => Some(tab),
                _ => None,
            };
            return sheet(&low).then(|| self.choose(x, part, under)).flatten();
        }
        let fields = self.sheets();
        let [e] = fields.as_slice() else {
            return None;
        };
        let line = match e.value.as_deref() {
            Some("") => text.to_string(),
            _ => format!("\n{text}"),
        };
        let acts = vec![
            Act::Reach { element: e.id },
            Act::Keys {
                chord: lang::chord("end", false)?,
            },
            Act::Type { text: line },
        ];
        let why = format!("Add \"{text}\" to \"{}\".", e.name.trim());
        Some(self.act(acts, why))
    }

    fn tick(&mut self, said: &str, on: bool, part: &str) -> Option<Out> {
        let (found, rest) = self.things(said, |e| e.role == Role::Check, None)?;
        let [e] = found.as_slice() else {
            return None;
        };
        let rest = rest.map(|rest| part.replacen(said, &rest, 1));
        let stands = self.eyes.on(e);
        if stands == Some(on) {
            return match rest {
                Some(rest) => self.deed(&rest),
                None => {
                    let key = if on { "m.already_on" } else { "m.already_off" };
                    Some(Out::Say(self.say(key, &[("x", e.name.trim())])))
                }
            };
        }
        let checked = stands.is_some() && rest.is_none();
        Some(then(self.press(e, Vec::new(), checked), rest))
    }

    /// Opens the thing named, or the one just searched for.
    fn reveal(&mut self, said: &str, part: &str, aim: Option<Aim>) -> Option<Out> {
        let low = plain(said);
        let mut said = said.to_string();
        if lang::is("w.back", &low) || lang::is("w.person", &low) {
            let before = self.past.before().to_string();
            said = lang::read(&before)
                .into_iter()
                .chain(lang::deed(&before))
                .map(|r| r.slot('t').to_string())
                .find(|t| !t.is_empty())?;
        }
        let under = match aim {
            Some(Aim::Under(tab)) => Some(tab),
            _ => None,
        };
        match self.things(&said, row, under.as_deref()) {
            Some((found, None)) => Some(match found.as_slice() {
                [e] => self.press(e, Vec::new(), false),
                many => self.which(&many.iter().collect::<Vec<_>>()),
            }),
            Some(_) => None,
            None if under.is_none() => self.under(&said, part),
            None => None,
        }
    }

    /// "Dark mode on".
    fn flip(&mut self, said: &str, on: bool) -> Option<Out> {
        match self.switch(said, on) {
            out @ (Out::Act { .. } | Out::Say(_)) => Some(out),
            _ => None,
        }
    }

    /// The page of Settings for one thing.
    fn setting(&mut self, said: &str) -> Option<Out> {
        if !self.fronts(SETTINGS) {
            return None;
        }
        let pages = |e: &Element| matches!(e.role, Role::Item | Role::Tab | Role::Link);
        if let Some((found, None)) = self.things(said, pages, None) {
            if let [e] = found.as_slice() {
                return Some(self.press(e, Vec::new(), false));
            }
        }
        // It is on this page.
        self.things(said, |_| true, None)?;
        let title = self.screen.window.as_ref()?.title.clone();
        Some(Out::Say(self.say("m.front", &[("x", &title)])))
    }

    /// Fills in a new thing and keeps it, from the control that starts one.
    fn fill(&mut self, r: &Request, part: &str, aim: Option<Aim>) -> Option<Out> {
        let (text, value) = (r.slot('t'), r.slot('v'));
        let (x, to) = (r.slot('x'), r.slot('f'));
        let (maker, commit, entries): (_, &[&str], Vec<Entry>) = match r.kind {
            "remind" => (
                "w.new_reminder",
                &["c.add", "c.save", "c.ok"],
                vec![("w.new_reminder", text)],
            ),
            "event" if clock(value) => (
                "w.new_event",
                &["c.save", "c.add", "c.ok"],
                vec![("w.field_title", x), ("w.field_time", value)],
            ),
            "contact" => (
                "w.new_contact",
                &["c.save", "c.add", "c.ok"],
                vec![("w.field_name", x), ("w.field_phone", value)],
            ),
            // A name alone may be anyone's: only an address is typed.
            "mail" | "draft" if to.contains('@') => {
                let mut entries = vec![("w.field_to", to)];
                entries.extend((!value.is_empty()).then_some(("w.field_subject", value)));
                entries.extend((!text.is_empty()).then_some(("w.field_body", text)));
                let commit: &[&str] = if r.kind == "mail" { &["c.send"] } else { &[] };
                ("c.compose", commit, entries)
            }
            _ => return None,
        };
        let screen = self.screen;
        if matches!(aim, Some(Aim::Filled)) {
            let live = || {
                shown(screen).filter(|e| e.enabled && matches!(e.role, Role::Button | Role::Link))
            };
            let done = commit
                .iter()
                .find_map(|list| live().find(|e| lang::is(list, &find::label(&e.name))));
            return Some(match done {
                Some(e) => self.press(e, Vec::new(), false),
                None => self.act(vec![keys(&["enter"])], "Press Enter.".into()),
            });
        }
        let fields: Vec<Option<&Element>> = entries
            .iter()
            .map(|(list, _)| {
                shown(screen)
                    .find(|e| e.enabled && field(e) && lang::is(list, &find::label(&e.name)))
            })
            .collect();
        if fields.iter().all(Option::is_some) {
            // What the person has begun is theirs.
            let begun = |e: &&Element| e.value.as_deref().is_some_and(|v| !v.trim().is_empty());
            if fields.iter().flatten().any(begun) {
                return None;
            }
            let acts = fields
                .iter()
                .flatten()
                .zip(&entries)
                .flat_map(|(e, (_, text))| {
                    let text = (*text).into();
                    [Act::Reach { element: e.id }, Act::Type { text }]
                })
                .collect();
            let said: Vec<&str> = entries.iter().map(|(_, text)| *text).collect();
            let out = self.act(acts, format!("Fill in \"{}\".", said.join("\", \"")));
            if commit.is_empty() {
                return Some(out);
            }
            self.past.aim = Some(Aim::Filled);
            return Some(then(out, Some(part.to_string())));
        }
        let start = shown(screen).find(|e| {
            e.enabled
                && matches!(e.role, Role::Button | Role::Link | Role::Item)
                && lang::is(maker, &find::label(&e.name))
        })?;
        Some(then(
            self.press(start, Vec::new(), false),
            Some(part.to_string()),
        ))
    }
}

/// The same act, with something left to do after it.
fn then(out: Out, rest: Option<String>) -> Out {
    match out {
        Out::Act { plan, .. } => Out::Act { plan, then: rest },
        out => out,
    }
}
