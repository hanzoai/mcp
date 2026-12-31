//! What a request means by what it does not name: the thing spoken of just
//! before, and the application such a thing lives in.

use super::apps::Apps;
use super::find::{self, name, near};
use super::lang::{self, edits, plain};
use super::rules::{called, shown, Cx, Out};
use crate::{Act, Element, Role};

/// The words for what an application holds, and the names it goes by where it
/// is installed.
pub(super) type Home = (&'static str, &'static [&'static str]);

pub(super) const REMINDERS: Home = ("w.in_reminders", &["reminders", "tasks", "to do"]);
pub(super) const CALENDAR: Home = ("w.in_calendar", &["calendar", "gnome calendar"]);
pub(super) const MAIL: Home = ("w.in_mail", &["mail", "outlook", "thunderbird"]);
pub(super) const SETTINGS: Home = ("w.in_settings", &["settings", "system settings"]);
pub(super) const FILES: Home = ("w.in_files", &["finder", "files", "file explorer"]);
pub(super) const WALLET: Home = ("c.pay", &["wallet", "bank", "banking"]);
pub(super) const CONTACTS: Home = ("w.in_contacts", &["contacts", "address book", "people"]);
/// A message is in Messages, or where there is no such thing, in the mail.
pub(super) const MESSAGES: Home = (
    "w.in_messages",
    &["messages", "mail", "outlook", "thunderbird"],
);
pub(super) const NOTES: Home = ("w.in_notes", &["notes", "sticky notes"]);

/// Applications a thing implies.
pub(super) const HOMES: &[Home] = &[
    REMINDERS,
    CALENDAR,
    MAIL,
    CONTACTS,
    MESSAGES,
    NOTES,
    ("w.in_music", &["music", "media player", "rhythmbox"]),
    FILES,
];

/// Whether `text` holds `phrase` as words; scripts written together hold it
/// anywhere.
pub(super) fn holds(text: &str, phrase: &str) -> bool {
    spots(text, phrase).next().is_some()
}

/// Where `text` holds `phrase`.
fn spots<'a>(text: &'a str, phrase: &'a str) -> impl Iterator<Item = usize> + 'a {
    let apart = move |at: usize| {
        !phrase.is_ascii()
            || (at == 0 || text.as_bytes()[at - 1] == b' ')
                && text[at + phrase.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| c == ' ')
    };
    text.match_indices(phrase)
        .map(|(at, _)| at)
        .filter(move |&at| apart(at))
}

/// The words before "about" or "called", and those after: the first say what
/// kind of thing it is, the rest which one.
pub(super) fn heads(low: &str) -> Vec<&str> {
    let mut cuts: Vec<(usize, usize)> = lang::all("w.topic")
        .flat_map(|w| spots(low, w).map(move |at| (at, at + w.len())))
        .collect();
    cuts.sort_unstable();
    let mut from = 0;
    let mut out = Vec::with_capacity(cuts.len() + 1);
    for (at, end) in cuts {
        if at >= from {
            out.push(&low[from..at]);
            from = end;
        }
    }
    out.push(&low[from..]);
    out
}

/// The application whose things the words speak of. Of two kinds the last said
/// is the thing: "the calendar note" is a note.
pub(super) fn home(low: &str) -> Option<Home> {
    let last = |text: &str, (cue, _): Home| {
        lang::all(cue)
            .flat_map(|w| spots(text, w).map(move |at| at + w.len()))
            .max()
    };
    heads(low).into_iter().find_map(|text| {
        // A reminder may be of anything.
        if any(text, REMINDERS.0) {
            return Some(REMINDERS);
        }
        HOMES
            .iter()
            .rev()
            .filter_map(|&home| Some((last(text, home)?, home)))
            .max_by_key(|(at, _)| *at)
            .map(|(_, home)| home)
    })
}

pub(super) fn any(text: &str, list: &str) -> bool {
    lang::all(list).any(|w| holds(text, w))
}

pub(super) fn starts(text: &str, list: &str) -> bool {
    lang::all(list).any(|w| {
        text.strip_prefix(w)
            .is_some_and(|r| r.is_empty() || r.starts_with(' ') || !w.is_ascii())
    })
}

/// Whether a word is under `key` in this language. A word that points in one is
/// another word in the next: Polish says "go" for "it", and "to" for "this".
fn own(tongue: usize, key: &str, word: &str) -> bool {
    lang::list(tongue, key).iter().any(|w| w == word)
}

/// Whether the request speaks of something already spoken of: "it", "that one",
/// or "this" and "that" with nothing of their own to name.
fn points(low: &str, tongue: usize) -> bool {
    if lang::list(tongue, "w.back").iter().any(|w| holds(low, w)) {
        return true;
    }
    let words: Vec<&str> = low.split(' ').collect();
    words.iter().enumerate().any(|(at, word)| {
        own(tongue, "w.demonstrative", word)
            && words
                .get(at + 1)
                .is_none_or(|next| own(tongue, "w.follows", next))
    })
}

/// Whether the words say a control's label: all of it, or its one word heard a
/// letter or two wrong.
fn said(label: &str, words: &[&str]) -> bool {
    let own: Vec<&str> = label
        .split(' ')
        .filter(|w| !lang::is("w.article", w))
        .collect();
    match own.as_slice() {
        [] => false,
        [one] => {
            let long = one.chars().count();
            let meant = lang::meanings(one);
            words.iter().any(|w| {
                w == one
                    || long >= 4
                        && one.is_ascii()
                        && !lang::is("w.follows", w)
                        && edits(w, one) <= 1 + usize::from(long >= 6)
                    || !meant.is_empty() && lang::meanings(w).iter().any(|m| meant.contains(m))
            })
        }
        many => many.iter().all(|part| words.contains(part)),
    }
}

/// Whether a new note is asked for, and nothing more.
fn jots(low: &str) -> bool {
    let mut rest = low
        .split(' ')
        .filter(|w| !lang::is("w.make", w) && !lang::is("w.article", w));
    lang::is("w.new_note", low)
        || starts(low, "w.make")
            && rest.next().is_some_and(|w| lang::is(NOTES.0, w))
            && rest.next().is_none()
}

impl Cx<'_> {
    /// The control or application a short follow-up means.
    pub(super) fn referred(&mut self, part: &str) -> Option<Out> {
        let low = plain(part);
        let before = plain(self.past.before());
        // "close this tab" names what is in front; "in a new window" does not.
        let here =
            low.split(' ').collect::<Vec<_>>().windows(2).any(|pair| {
                own(self.lang, "w.demonstrative", pair[0]) && lang::is("w.here", pair[1])
            });
        if here {
            return None;
        }
        let about = starts(&low, "w.about");
        if lang::asks(part) && !about && !starts(&low, "w.polite") {
            return None;
        }
        let points = points(&low, self.lang);
        // "copy the invoices into a folder", with no invoice to be seen, is
        // done where files are, not by a button that says the verb.
        let filed = starts(&low, "w.fetch") && any(&low, "w.in_files") && !self.shows(&low);
        let screen = self.screen;
        let words: Vec<&str> = low.split(' ').collect();
        // "I'm not going tomorrow, delete it" asks for Delete, not Tomorrow.
        // A negated clause ("don't send it yet") never picks a button to press.
        let negated = |s: &str| {
            let trimmed = s.trim();
            [
                "don't ", "dont ", "do not ", "never ", "nie ", "no ", "ne ", "不要", "别",
            ]
            .iter()
            .any(|p| trimmed.starts_with(p))
        };
        let clauses: Vec<String> = part
            .split([',', ';', '，', '、', '；'])
            .map(plain)
            .collect();
        if clauses.iter().any(|c| self::points(c, self.lang) && negated(c))
            && !clauses.iter().any(|c| self::points(c, self.lang) && !negated(c))
        {
            return None;
        }
        let clause = clauses
            .into_iter()
            .rfind(|c| self::points(c, self.lang) && !negated(c));
        let told: Vec<&str> = clause.as_deref().unwrap_or(&low).split(' ').collect();
        let asked: Vec<&str> = before.split(' ').collect();
        let app = screen
            .window
            .as_ref()
            .map(|w| plain(&w.app))
            .unwrap_or_default();
        // The thing spoken of: the longest label the last request holds.
        let thing = shown(screen)
            .filter(|e| e.enabled && e.role != Role::Menu)
            .map(|e| (e, find::label(&e.name)))
            .filter(|(_, label)| {
                *label != app
                    && !label.is_empty()
                    && label
                        .split(' ')
                        .filter(|w| !lang::is("w.article", w))
                        .all(|w| asked.contains(&w))
            })
            .max_by_key(|(_, label)| label.len())
            .map(|(e, _)| e);
        // A control that does what the request says.
        let doers: Vec<&Element> = shown(screen)
            .filter(|e| {
                e.enabled
                    && matches!(
                        e.role,
                        Role::Button | Role::Link | Role::Tab | Role::Check | Role::Radio
                    )
            })
            .filter(|e| {
                let label = find::label(&e.name);
                // With nothing said before, only "archive the invoice".
                let verb = words.first() == Some(&label.as_str())
                    && !filed
                    && (!before.is_empty()
                        || words.get(1).is_some_and(|w| {
                            lang::is("w.definite", w) || own(self.lang, "w.demonstrative", w)
                        }));
                // "highlight the total" formats it; it asks for no button.
                let words = if verb { &words } else { &told };
                (points || verb) && !lang::is("w.formats", &label) && said(&label, words)
            })
            .collect();
        match doers.as_slice() {
            [e] => return Some(self.press(e, Vec::new(), false)),
            [] => {}
            many => {
                // One per row: the row of the thing spoken of.
                let row = thing.and_then(|t| {
                    let at = (t.rect.y, t.rect.x, t.id);
                    many.iter()
                        .copied()
                        .filter(|e| (e.rect.y, e.rect.x, e.id) > at)
                        .min_by_key(|e| (e.rect.y, e.rect.x, e.id))
                });
                return Some(match row {
                    Some(e) => self.press(e, Vec::new(), false),
                    None => self.which(many),
                });
            }
        }
        if !points || before.is_empty() {
            return None;
        }
        if let Some(e) = thing {
            if about || starts(&low, "w.upon") {
                return Some(self.press(e, Vec::new(), false));
            }
        }
        // The application asked for before is where it is.
        // Only where the request before named it: one it merely implied is not
        // what "it" means.
        let target = self
            .past
            .opened()
            .map(|t| (t.to_lowercase(), t))
            .filter(|(low, _)| {
                *low != app && asked.iter().any(|w| *w == low || low.split(' ').any(|t| t == *w))
            })?
            .1;
        // "Open it" is done once it shows; anything else is done there.
        let only = lang::read(part).is_some_and(|r| matches!(r.kind, "open" | "show" | "switch"));
        Some(self.bring(target.clone(), target, (!only).then_some(part)))
    }

    /// Brings an application to the front, where what was asked is read again.
    fn bring(&mut self, target: String, name: String, part: Option<&str>) -> Out {
        let why = format!("Open {name}.");
        match self.act(vec![Act::Open { target }], why) {
            Out::Act { plan, .. } => Out::Act {
                plan,
                then: part.map(str::to_string),
            },
            out => out,
        }
    }

    /// One of several controls of a name: the one of the row or card whose
    /// name the request says.
    pub(super) fn row(&mut self, part: &str) -> Option<Out> {
        let low = plain(part);
        let words: Vec<&str> = low.split(' ').collect();
        let screen = self.screen;
        // The controls the request names, by the words of their label.
        let named: Vec<(&Element, String)> = shown(screen)
            .filter(|e| e.enabled && matches!(e.role, Role::Button | Role::Link | Role::Item))
            .map(|e| (e, find::label(&e.name)))
            .filter(|(_, label)| !label.is_empty() && label.split(' ').all(|w| words.contains(&w)))
            .collect();
        let label = named
            .iter()
            .map(|(_, l)| l)
            .find(|l| named.iter().filter(|(_, o)| o == *l).count() > 1)?;
        let controls: Vec<&Element> = named
            .iter()
            .filter(|(_, l)| l == label)
            .map(|(e, _)| *e)
            .collect();
        // What the request says beyond the control's own name picks the row.
        let others: Vec<&str> = words
            .iter()
            .copied()
            .filter(|w| !lang::is("w.article", w) && !label.split(' ').any(|l| l == *w))
            .collect();
        let score = |e: &Element| {
            let name = find::label(&e.name);
            let held: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
            others.iter().filter(|w| held.contains(w)).count()
        };
        let mut names = shown(screen)
            .filter(|e| !controls.iter().any(|c| c.id == e.id))
            .map(|e| (score(e), e))
            .filter(|(n, _)| *n > 0)
            .collect::<Vec<_>>();
        names.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        let name = match names.as_slice() {
            [(_, one)] => *one,
            [(best, one), (next, _), ..] if best > next => *one,
            _ => return None,
        };
        let at = name.rect;
        let overlap = |a: i32, al: i32, b: i32, bl: i32| a < b + bl && b < a + al;
        let beside = controls
            .iter()
            .find(|c| overlap(c.rect.y, c.rect.h, at.y, at.h));
        // Above and touching is a caption under its button; else a card has
        // its button below its name.
        let touching = controls.iter().find(|c| {
            overlap(c.rect.x, c.rect.w, at.x, at.w)
                && (0..4).contains(&(at.y - c.rect.y - c.rect.h))
        });
        let below = controls
            .iter()
            .filter(|c| overlap(c.rect.x, c.rect.w, at.x, at.w) && c.rect.y >= at.y + at.h)
            .min_by_key(|c| c.rect.y);
        let chosen = *beside.or(touching).or(below)?;
        Some(self.press(chosen, Vec::new(), false))
    }

    /// Whether something the request names, past its verb, is on the screen.
    fn shows(&self, low: &str) -> bool {
        let wanted: Vec<&str> = low
            .split(' ')
            .skip(1)
            .filter(|w| w.len() >= 4 && !any(w, "w.in_files"))
            .collect();
        shown(self.screen).any(|e| {
            find::label(&e.name)
                .split(' ')
                .any(|h| wanted.iter().any(|w| near(w, h)))
        })
    }

    /// The application, or the web, that what is asked for lives in.
    pub(super) fn implied(&mut self, part: &str) -> Option<Out> {
        let low = plain(part);
        // "make me a note" where a "New Note" control is up presses it.
        let new = starts(&low, "w.make")
            .then(|| {
                shown(self.screen).find(|e| {
                    e.enabled
                        && matches!(e.role, Role::Button | Role::Item | Role::Link)
                        && find::label(&e.name)
                            .strip_prefix("new ")
                            .is_some_and(|thing| low.ends_with(&format!(" {thing}")))
                })
            })
            .flatten();
        if let Some(e) = new {
            return Some(self.press(e, Vec::new(), false));
        }
        // "this email" / "the last message" is the one in front.
        if !starts(&low, "w.fetch") && !jots(&low)
            || any(&low, "w.the_word")
            || low.split(' ').any(|w| {
                lang::list(self.lang, "w.demonstrative")
                    .iter()
                    .any(|d| d == w)
                    || lang::is("w.ord", w)
                    || lang::is("w.last", w)
            })
        {
            return None;
        }
        if any(&low, "w.online") || any(&low, "w.sites") {
            let query = lang::all("w.fetch")
                .find_map(|verb| low.strip_prefix(verb))
                .unwrap_or(&low)
                .trim_start();
            let target = lang::search(query);
            let why = format!("Search the web for \"{query}\".");
            return Some(self.act(vec![Act::Open { target }], why));
        }
        let role = ["w.role_button", "w.role_field", "w.role_tab", "w.role_link"];
        if role.iter().any(|list| any(&low, list)) {
            return None;
        }
        // What is asked for is already here under its own name.
        let words: Vec<&str> = low.split(' ').collect();
        let links: Vec<&Element> = shown(self.screen)
            .filter(|e| e.enabled && e.role == Role::Link)
            .filter(|e| said(&find::label(&e.name), &words))
            .collect();
        if let [e] = links.as_slice() {
            if starts(&low, "w.upon") {
                return Some(self.press(e, Vec::new(), false));
            }
        }
        let home = home(&low)?;
        if self.fronts(home) && !self.screen.elements.is_empty() {
            return None;
        }
        // A file is also whatever the application in front calls one.
        if home.0 == "w.in_files" && self.shows(&low) {
            return None;
        }
        self.go(home, part)
    }

    /// Whether the application is the one in front.
    pub(super) fn fronts(&self, (_, names): Home) -> bool {
        let front = self
            .screen
            .window
            .as_ref()
            .map(|w| plain(&w.app))
            .unwrap_or_default();
        names.contains(&front.as_str())
            || lang::meanings(&front)
                .iter()
                .any(|m| lang::meanings(names[0]).contains(m))
    }

    /// Brings the application forward to do the rest there.
    pub(super) fn go(&mut self, (_, names): Home, part: &str) -> Option<Out> {
        let open = names.iter().find_map(|name| {
            let mut windows = self.screen.windows.iter();
            windows.find(|w| w.pid != std::process::id() && called(w, name))
        });
        let already = open.is_some_and(|w| self.screen.window.as_ref().is_some_and(|f| f.id == w.id));
        if already && !self.screen.elements.is_empty() {
            return None;
        }
        if let Some(w) = open.filter(|_| !already) {
            let why = format!("Switch to {}.", w.app);
            return match self.act(vec![Act::Focus { window: w.id }], why) {
                Out::Act { plan, .. } => Some(Out::Act {
                    plan,
                    then: Some(part.to_string()),
                }),
                out => Some(out),
            };
        }
        let installed = names.iter().find_map(|n| {
            let mut apps = self
                .apps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let found = apps.get_or_insert_with(Apps::system).find(&name(n, 0));
            found.into_iter().next()
        })?;
        // Opened for this a moment ago, whatever its window is called.
        if self
            .past
            .opened()
            .is_some_and(|last| last == installed.open)
        {
            return None;
        }
        Some(self.bring(installed.open, installed.name, Some(part)))
    }
}
