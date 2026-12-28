//! What a request means by what it does not name: the thing spoken of just
//! before, and the application such a thing lives in.

use super::apps::Apps;
use super::find::{self, name, near};
use super::lang::{self, edits, plain};
use super::rules::{shown, Cx, Out};
use crate::{Act, Element, Role};

/// Applications a thing implies, the more particular first, and the names each
/// goes by where it is installed.
const HOMES: &[(&str, &[&str])] = &[
    ("w.in_reminders", &["reminders", "tasks", "to do"]),
    ("w.in_calendar", &["calendar", "gnome calendar"]),
    ("w.in_mail", &["mail", "outlook", "thunderbird"]),
    ("w.in_messages", &["messages"]),
    ("w.in_notes", &["notes", "sticky notes"]),
    ("w.in_music", &["music", "media player", "rhythmbox"]),
    ("w.in_files", &["finder", "files", "file explorer"]),
];

/// Whether `text` holds `phrase` as words; scripts written together hold it
/// anywhere.
fn holds(text: &str, phrase: &str) -> bool {
    if !phrase.is_ascii() {
        return text.contains(phrase);
    }
    text.match_indices(phrase).any(|(at, _)| {
        (at == 0 || text.as_bytes()[at - 1] == b' ')
            && text[at + phrase.len()..]
                .chars()
                .next()
                .is_none_or(|c| c == ' ')
    })
}

fn any(text: &str, list: &str) -> bool {
    lang::all(list).any(|w| holds(text, w))
}

fn starts(text: &str, list: &str) -> bool {
    lang::all(list).any(|w| {
        text.strip_prefix(w)
            .is_some_and(|r| r.is_empty() || r.starts_with(' ') || !w.is_ascii())
    })
}

/// Whether the request speaks of something already spoken of: "it", "that one",
/// or "this" and "that" with nothing of their own to name.
fn points(low: &str) -> bool {
    if any(low, "w.back") {
        return true;
    }
    let words: Vec<&str> = low.split(' ').collect();
    words.iter().enumerate().any(|(at, word)| {
        lang::is("w.demonstrative", word)
            && words
                .get(at + 1)
                .is_none_or(|next| lang::is("w.follows", next))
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

impl Cx<'_> {
    /// The control or application a short follow-up means.
    pub(super) fn referred(&mut self, part: &str) -> Option<Out> {
        let low = plain(part);
        let before = plain(self.past.before());
        // "close this tab" names what is in front; "in a new window" does not.
        let here = low
            .split(' ')
            .collect::<Vec<_>>()
            .windows(2)
            .any(|pair| lang::is("w.demonstrative", pair[0]) && lang::is("w.here", pair[1]));
        if before.is_empty() || here {
            return None;
        }
        let about = starts(&low, "w.about");
        if lang::asks(part) && !about && !starts(&low, "w.polite") {
            return None;
        }
        let points = points(&low);
        let screen = self.screen;
        let words: Vec<&str> = low.split(' ').collect();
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
                (points || words.first() == Some(&label.as_str())) && said(&label, &words)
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
        if !points {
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
            .filter(|(low, _)| *low != app && asked.iter().any(|w| low.contains(w) && w.len() > 3))?
            .1;
        let why = format!("Open {target}.");
        Some(self.act(vec![Act::Open { target }], why))
    }

    /// The application, or the web, that what is asked for lives in.
    pub(super) fn implied(&mut self, part: &str) -> Option<Out> {
        let low = plain(part);
        if !starts(&low, "w.fetch") || any(&low, "w.the_word") {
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
        let link = shown(self.screen)
            .find(|e| e.enabled && e.role == Role::Link && said(&find::label(&e.name), &words));
        if let Some(e) = link {
            return Some(self.press(e, Vec::new(), false));
        }
        let (cue, names) = HOMES.iter().find(|(cue, _)| any(&low, cue))?;
        let screen = self.screen;
        let front = screen
            .window
            .as_ref()
            .map(|w| plain(&w.app))
            .unwrap_or_default();
        let home = names.contains(&front.as_str())
            || lang::meanings(&front)
                .iter()
                .any(|m| lang::meanings(names[0]).contains(m));
        if home && !screen.elements.is_empty() {
            return None;
        }
        // A file is also whatever the application in front calls one.
        if *cue == "w.in_files" {
            let wanted: Vec<&str> = low
                .split(' ')
                .skip(1)
                .filter(|w| w.len() >= 4 && !any(w, cue))
                .collect();
            let here = shown(screen).any(|e| {
                find::label(&e.name)
                    .split(' ')
                    .any(|h| wanted.iter().any(|w| near(w, h)))
            });
            if here {
                return None;
            }
        }
        let installed = names.iter().find_map(|n| {
            let mut apps = self
                .apps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let found = apps.get_or_insert_with(Apps::system).find(&name(n, 0));
            found.into_iter().next()
        })?;
        let why = format!("Open {}.", installed.name);
        Some(self.act(
            vec![Act::Open {
                target: installed.open,
            }],
            why,
        ))
    }
}
