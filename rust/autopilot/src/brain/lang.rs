//! The words the rules know, read once from `words.txt`, and how a request is
//! matched against them. Nothing here reads the screen: what kind a request is
//! depends on the request alone.

use std::collections::HashMap;
use std::sync::OnceLock;

const WORDS: &str = include_str!("words.txt");

/// One character as it is compared: lower case, without a Latin accent, and
/// with the punctuation of other scripts made plain. One in, one out, so a
/// position in the folded text is the same position in the original.
pub(super) fn fold(c: char) -> char {
    if c.is_ascii() {
        return match c {
            '\t' | '\n' => ' ',
            c => c.to_ascii_lowercase(),
        };
    }
    let c = c.to_lowercase().next().unwrap_or(c);
    match c {
        'à' | 'á' | 'â' | 'ä' | 'ã' | 'ą' => 'a',
        'è' | 'é' | 'ê' | 'ë' | 'ę' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ç' | 'ć' => 'c',
        'ñ' | 'ń' => 'n',
        'ł' => 'l',
        'ś' => 's',
        'ź' | 'ż' => 'z',
        '’' | '‘' => '\'',
        '“' | '”' | '«' | '»' | '「' | '」' | '『' | '』' => '"',
        '，' | '、' => ',',
        '？' => '?',
        '！' => '!',
        '。' => '.',
        '；' => ';',
        '：' => ':',
        '\u{a0}' => ' ',
        c => c,
    }
}

pub(super) fn folded(text: &str) -> String {
    text.chars().map(fold).collect()
}

/// Folded, trimmed of the punctuation around it, spaces single.
pub(super) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    plain_into(text, &mut out);
    out
}

/// [`plain`] into a buffer a caller keeps, for work done once per control.
pub(super) fn plain_into(text: &str, out: &mut String) {
    let around = |c: char| {
        matches!(
            c,
            ' ' | '.' | ',' | ':' | ';' | '!' | '?' | '¿' | '¡' | '…' | '"' | '\''
        )
    };
    out.clear();
    for c in text.chars().map(fold) {
        if !c.is_whitespace() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.truncate(out.trim_end_matches(around).len());
    let lead = out.len() - out.trim_start_matches(around).len();
    out.drain(..lead);
}

#[derive(Debug)]
enum Seg {
    Lit(Vec<char>),
    Slot(char),
}

#[derive(Debug)]
struct Pattern {
    key: &'static str,
    lang: usize,
    segs: Vec<Seg>,
    /// Characters of fixed text: the more, the surer the match.
    weight: usize,
}

struct Lang {
    code: &'static str,
    lists: HashMap<&'static str, Vec<String>>,
    says: HashMap<&'static str, &'static str>,
}

struct Book {
    langs: Vec<Lang>,
    /// Surest first.
    patterns: Vec<Pattern>,
    /// What is asked done to a person's own things, surest first.
    deeds: Vec<Pattern>,
    /// A folded name to the things it can mean.
    meanings: HashMap<String, Vec<&'static str>>,
    chords: HashMap<&'static str, Vec<&'static str>>,
    /// What each site known is called, the longest name first.
    sites: Vec<(String, &'static str)>,
    /// A folded word to the languages that use it, a bit for each.
    tongues: HashMap<String, u32>,
}

fn pattern(text: &str, key: &'static str, lang: usize) -> Pattern {
    let mut segs = Vec::new();
    let mut lit = Vec::new();
    let mut chars = text.chars().map(fold);
    while let Some(c) = chars.next() {
        if c == '{' {
            if let Some(slot) = chars.next() {
                chars.next();
                if !lit.is_empty() {
                    segs.push(Seg::Lit(std::mem::take(&mut lit)));
                }
                segs.push(Seg::Slot(slot));
            }
        } else {
            lit.push(c);
        }
    }
    if !lit.is_empty() {
        segs.push(Seg::Lit(lit));
    }
    let weight = segs
        .iter()
        .map(|s| match s {
            // A character of an unspaced script says as much as a short word.
            Seg::Lit(l) => l.iter().map(|c| if wide(*c) { 3 } else { 1 }).sum(),
            Seg::Slot(_) => 0,
        })
        .sum();
    Pattern {
        key,
        lang,
        segs,
        weight,
    }
}

/// Hangul and Han.
pub(super) fn wide(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}' | '\u{3400}'..='\u{4dbf}')
}

fn book() -> &'static Book {
    static BOOK: OnceLock<Book> = OnceLock::new();
    BOOK.get_or_init(|| load(WORDS))
}

fn load(text: &'static str) -> Book {
    let mut book = Book {
        langs: Vec::new(),
        patterns: Vec::new(),
        deeds: Vec::new(),
        meanings: HashMap::new(),
        chords: HashMap::new(),
        sites: Vec::new(),
        tongues: HashMap::new(),
    };
    let mut chords = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(code) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            chords = code == "chords";
            if !chords {
                book.langs.push(Lang {
                    code,
                    lists: HashMap::new(),
                    says: HashMap::new(),
                });
            }
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else {
            continue;
        };
        if chords {
            book.chords
                .insert(key, value.split(" | ").map(str::trim).collect());
            continue;
        }
        let at = book.langs.len().saturating_sub(1);
        let Some(lang) = book.langs.get_mut(at) else {
            continue;
        };
        if !key.starts_with("m.") {
            for word in words(&folded(value)).filter(|w| w.len() > 1) {
                *book.tongues.entry(word.to_string()).or_default() |= 1 << at;
            }
        }
        if let Some(kind) = key.strip_prefix("t.") {
            book.patterns
                .extend(value.split(" | ").map(|p| pattern(p.trim(), kind, at)));
        } else if let Some(kind) = key.strip_prefix("d.") {
            book.deeds
                .extend(value.split(" | ").map(|p| pattern(p.trim(), kind, at)));
        } else if key.starts_with("m.") {
            lang.says.insert(key, value);
        } else {
            let list: Vec<String> = value.split(" | ").map(folded).collect();
            if let Some(thing) = key.strip_prefix("c.") {
                for name in &list {
                    let known = book.meanings.entry(name.trim().to_string()).or_default();
                    if !known.contains(&thing) {
                        known.push(thing);
                    }
                }
            }
            lang.lists.insert(key, list);
        }
    }
    for (name, things) in &book.meanings {
        let site = things
            .iter()
            .find(|t| book.chords.contains_key(format!("home.{t}").as_str()));
        if let Some(site) = site {
            book.sites.push((name.clone(), site));
        }
    }
    book.sites
        .sort_by(|(a, _), (b, _)| b.len().cmp(&a.len()).then(a.cmp(b)));
    // Stable, so the language written first wins a tie.
    book.patterns.sort_by_key(|p| std::cmp::Reverse(p.weight));
    book.deeds.sort_by_key(|p| std::cmp::Reverse(p.weight));
    book
}

/// Every language's words under `key`.
pub(super) fn all(key: &str) -> impl Iterator<Item = &'static str> + '_ {
    book()
        .langs
        .iter()
        .filter_map(move |l| l.lists.get(key))
        .flatten()
        .map(String::as_str)
}

/// One language's words under `key`.
pub(super) fn list(lang: usize, key: &str) -> &'static [String] {
    book()
        .langs
        .get(lang)
        .and_then(|l| l.lists.get(key))
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Whether `word`, folded, is under `key` in any language.
pub(super) fn is(key: &str, word: &str) -> bool {
    all(key).any(|w| w.trim() == word)
}

#[cfg(test)]
pub(super) fn codes() -> Vec<&'static str> {
    book().langs.iter().map(|l| l.code).collect()
}

#[cfg(test)]
pub(super) fn keys(lang: usize) -> Vec<&'static str> {
    let book = book();
    let mut keys: Vec<&str> = book.langs[lang]
        .lists
        .keys()
        .chain(book.langs[lang].says.keys())
        .copied()
        .collect();
    keys.extend(
        book.patterns
            .iter()
            .chain(&book.deeds)
            .filter(|p| p.lang == lang)
            .map(|p| p.key),
    );
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// What this name can mean, whatever language it is in.
pub(super) fn meanings(name: &str) -> &'static [&'static str] {
    book()
        .meanings
        .get(name)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The keys of a shortcut on this system; `None` when it has none.
pub(super) fn chord(shortcut: &str, terminal: bool) -> Option<Vec<String>> {
    let chords = &book().chords;
    let row = terminal
        .then(|| chords.get(format!("term.{shortcut}").as_str()))
        .flatten()
        .or_else(|| chords.get(shortcut))?;
    let at = if cfg!(target_os = "macos") {
        1
    } else if cfg!(windows) {
        2
    } else {
        0
    };
    let chord = *row.get(at)?;
    if chord == "-" {
        return None;
    }
    // A plus at the end is the key itself.
    let mut keys: Vec<String> = chord
        .split('+')
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    if chord.ends_with('+') {
        keys.push("+".into());
    }
    Some(keys)
}

/// Where the site of this name begins: "github", "the google website".
pub(super) fn home(name: &str) -> Option<&'static str> {
    let site = known(name)?;
    let row = book().chords.get(format!("home.{site}").as_str())?;
    row.first().copied()
}

/// The site of this name, with or without a word for a site beside it.
fn known(name: &str) -> Option<&'static str> {
    let named = |name: &str| {
        let sites = &book().sites;
        sites.iter().find(|(n, _)| n == name).map(|(_, site)| *site)
    };
    named(name).or_else(|| {
        all("w.site").find_map(|word| {
            let rest = name.strip_suffix(word).or_else(|| name.strip_prefix(word))?;
            named(rest.trim())
        })
    })
}

/// The address of the results page for `query` on the site called `name`.
pub(super) fn search_on(name: &str, query: &str) -> Option<String> {
    Some(results(known(name)?, query))
}

/// The address of the results page for `query`.
pub(super) fn search(query: &str) -> String {
    let (site, query) = site(query);
    results(site, query)
}

fn results(site: &str, query: &str) -> String {
    let page = book()
        .chords
        .get(site)
        .and_then(|row| row.first())
        .copied()
        .unwrap_or_default();
    let mut escaped = String::new();
    for b in query.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            escaped.push(char::from(b));
        } else if b == b' ' {
            escaped.push('+');
        } else {
            escaped.push_str(&format!("%{b:02X}"));
        }
    }
    page.replace("{q}", &escaped)
}

/// "Berlin in the city field": the text and the field it goes into.
pub(super) fn into_field(text: &str) -> Option<(&str, &str)> {
    let text = text.trim().trim_end_matches('.');
    let low = text.to_ascii_lowercase();
    if !low.ends_with(" field") && !low.ends_with(" box") {
        return None;
    }
    [" in the ", " into the "].iter().find_map(|joint| {
        let at = low.rfind(joint)?;
        Some((&text[..at], &text[at + joint.len()..]))
    })
}

/// An address as it is written: "dot com" is ".com", and a verb that lost its
/// space is given it back where what follows is surely a site.
fn spaced(request: &str) -> String {
    let mut text = request.to_string();
    for end in ["com", "org", "net"] {
        text = text.replace(&format!(" dot {end}"), &format!(".{end}"));
    }
    let Some((verb, rest)) = ["open", "visit"].iter().find_map(|verb| {
        let head = text.get(..verb.len())?;
        head.eq_ignore_ascii_case(verb)
            .then(|| (*verb, &text[verb.len()..]))
    }) else {
        return text;
    };
    let low = rest.to_ascii_lowercase();
    let site = low.split(['.', '/']).next().unwrap_or_default();
    let sure = is("w.known_sites", site) && low[site.len()..].starts_with('.');
    if sure {
        format!("{verb} {rest}")
    } else {
        text
    }
}

/// The site a search names, "cats on youtube", and what is left to look for.
fn site(query: &str) -> (&'static str, &str) {
    for (name, site) in &book().sites {
        // Most searches name no site: that is seen before any word is built.
        let holds = query
            .as_bytes()
            .windows(name.len())
            .any(|w| w.eq_ignore_ascii_case(name.as_bytes()));
        if !holds {
            continue;
        }
        for on in all("w.site_on") {
            let tail = format!(" {on} {name}");
            let head = format!("{on} {name} ");
            let at = query.len().saturating_sub(tail.len());
            if query.is_char_boundary(at) && query[at..].eq_ignore_ascii_case(&tail) {
                return (site, &query[..at]);
            }
            if query.is_char_boundary(head.len())
                && query
                    .get(..head.len())
                    .is_some_and(|q| q.eq_ignore_ascii_case(&head))
            {
                return (site, &query[head.len()..]);
            }
        }
    }
    ("web", query)
}

/// The words of a folded text.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// The language a text is written in, by its script, else the one that knows
/// the most of its words; the language written first wins a tie.
pub(super) fn guess(text: &str) -> usize {
    let book = book();
    let of = |code: &str| book.langs.iter().position(|l| l.code == code).unwrap_or(0);
    if text.chars().any(|c| matches!(c, '\u{ac00}'..='\u{d7a3}')) {
        return of("ko");
    }
    if text.chars().any(wide) {
        return of("zh");
    }
    let mut known = vec![0; book.langs.len()];
    for word in words(&folded(text)) {
        let tongues = book.tongues.get(word).copied().unwrap_or_default();
        for (at, n) in known.iter_mut().enumerate() {
            *n += tongues >> at & 1;
        }
    }
    let most = known.iter().max().copied().unwrap_or_default();
    known.iter().position(|n| *n == most).unwrap_or(0)
}

/// What is said back, in the language of the request.
pub(super) fn say(lang: usize, key: &str, fill: &[(&str, &str)]) -> String {
    let book = book();
    let text = book
        .langs
        .get(lang)
        .and_then(|l| l.says.get(key))
        .or_else(|| book.langs.first().and_then(|l| l.says.get(key)))
        .copied()
        .unwrap_or_default();
    // One pass, so what is filled in is never read as a place to fill.
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        match fill.iter().find(|(k, _)| {
            tail[1..]
                .strip_prefix(k)
                .is_some_and(|t| t.starts_with('}'))
        }) {
            Some((k, v)) => {
                out.push_str(v);
                rest = &tail[k.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A request that matched a pattern.
#[derive(Clone, Debug, Default)]
pub(super) struct Request {
    pub kind: &'static str,
    pub lang: usize,
    pub slots: Vec<(char, String)>,
    /// How much of the request the pattern itself says.
    pub weight: usize,
}

impl Request {
    pub fn slot(&self, slot: char) -> &str {
        self.slots
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }
}

/// Where each slot lies, when `segs` covers all of `text`.
fn fit(segs: &[Seg], text: &[char], from: usize, out: &mut Vec<(char, usize, usize)>) -> bool {
    let Some(seg) = segs.first() else {
        return from == text.len();
    };
    match seg {
        Seg::Lit(lit) => {
            text[from..].starts_with(lit) && fit(&segs[1..], text, from + lit.len(), out)
        }
        Seg::Slot(slot) => {
            let held = |end: usize, out: &mut Vec<(char, usize, usize)>| {
                if text[from..end].iter().all(|c| c.is_whitespace()) {
                    return false;
                }
                // Quoted text is never cut apart.
                if text[from..end].iter().filter(|&&c| c == '"').count() % 2 == 1 {
                    return false;
                }
                if *slot == 'n' {
                    let said: String = text[from..end].iter().collect();
                    if number(said.trim()).is_none() {
                        return false;
                    }
                }
                out.push((*slot, from, end));
                if fit(&segs[1..], text, end, out) {
                    return true;
                }
                out.pop();
                false
            };
            match segs.get(1) {
                None => held(text.len(), out),
                Some(Seg::Slot(_)) => false,
                Some(Seg::Lit(next)) => {
                    let mut ends: Vec<usize> = (from + 1..=text.len().saturating_sub(next.len()))
                        .filter(|&i| text[i..].starts_with(next))
                        .collect();
                    // Text to be typed keeps what looks like the separator.
                    if *slot == 't' {
                        ends.reverse();
                    }
                    ends.into_iter().any(|end| held(end, out))
                }
            }
        }
    }
}

pub(super) fn number(word: &str) -> Option<i32> {
    word.parse().ok().or_else(|| {
        book().langs.iter().find_map(|l| {
            l.lists
                .get("w.num")?
                .iter()
                .position(|n| n == word)
                .and_then(|i| i32::try_from(i).ok())
        })
    })
}

/// The kinds whose text is kept exactly as said.
pub(super) fn literal(kind: &str) -> bool {
    matches!(
        kind,
        "write" | "write_in" | "seek" | "enter" | "run" | "tell" | "answer" | "set"
    )
}

/// `text` without the polite words before it.
fn led(mut text: &str) -> &str {
    loop {
        let low = folded(text);
        let Some(lead) = all("w.lead").find(|w| {
            low.strip_prefix(*w)
                .is_some_and(|r| r.starts_with([' ', ',']) && !r.trim().is_empty())
        }) else {
            return text;
        };
        let skip = text
            .char_indices()
            .nth(lead.chars().count())
            .map_or(text.len(), |(i, _)| i);
        text = text[skip..].trim_start_matches([' ', ',']);
    }
}

/// `text` without the polite words around it.
pub(super) fn trimmed(text: &str) -> String {
    let mut out = text.to_string();
    loop {
        let fold = folded(&out);
        let chars = out.chars().count();
        // An unspaced script needs no space after the word.
        let lead = all("w.lead").find(|w| {
            fold.strip_prefix(*w).is_some_and(|r| {
                let joined = w.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}'));
                !r.trim().is_empty() && (r.starts_with([' ', ',']) || joined)
            })
        });
        if let Some(lead) = lead {
            out = out
                .chars()
                .skip(lead.chars().count())
                .collect::<String>()
                .trim_start_matches([' ', ','])
                .to_string();
            continue;
        }
        let tail = all("w.tail").find(|w| {
            fold.strip_suffix(*w).is_some_and(|r| {
                !r.trim().is_empty() && (r.ends_with([' ', ',']) || r.chars().any(wide))
            })
        });
        if let Some(tail) = tail {
            out = out
                .chars()
                .take(chars - tail.chars().count())
                .collect::<String>()
                .trim_end_matches([' ', ','])
                .to_string();
            continue;
        }
        return out;
    }
}

/// A pattern that fits, and where each of its slots lies.
type Match = (&'static Pattern, Vec<(char, usize, usize)>);

fn exact(text: &str) -> Option<Request> {
    surest(book().patterns.iter(), text)
}

/// What is asked done to a person's own thing: a kind of request apart, read
/// only where no control here is what was named.
pub(super) fn deed(text: &str) -> Option<Request> {
    let put = composed(text);
    let text = trimmed(stopped(&put));
    let best = surest(book().deeds.iter(), &text)?;
    // "Share analytics off" shares nothing: its last word says what is done.
    let turns = |kind: &str| matches!(kind, "on" | "off");
    let x = best.slot('x');
    if turns(best.kind) || x.is_empty() || !text.ends_with(x) {
        return Some(best);
    }
    surest(book().deeds.iter().filter(|p| turns(p.key)), &text).or(Some(best))
}

/// Whether what follows an "and" is a deed of its own: "pin the note and
/// archive the letter", but not "type salt and share it out".
fn apart(before: &str, after: &str) -> bool {
    let verb = |r: &Request| !matches!(r.kind, "on" | "off" | "settings");
    let kept = |r: &Request| matches!(r.kind, "remind" | "event" | "mail" | "draft" | "append");
    match (deed(before), deed(after)) {
        (_, None) => false,
        (Some(one), Some(two)) if states(&one) => states(&two) || verb(&two),
        (Some(one), Some(two)) => verb(&two) && !kept(&one),
        (None, Some(two)) => verb(&two) && read(before).is_some_and(|r| !literal(r.kind)),
    }
}

/// "Wifi off", of something known to be on or off.
fn states(r: &Request) -> bool {
    let what = plain(r.slot('x'));
    let what = all("w.article")
        .find_map(|w| what.strip_prefix(w)?.strip_prefix(' '))
        .unwrap_or(&what);
    matches!(r.kind, "on" | "off") && !meanings(what).is_empty()
}

/// What follows an "and" where the state was said once: "dark mode on, and the
/// night light too" is one thing on and then another.
fn shared(before: &str, after: &str) -> Option<String> {
    let said = deed(before).filter(states)?;
    let after = all("w.and")
        .find_map(|w| after.strip_prefix(w)?.strip_prefix(' '))
        .unwrap_or(after);
    let other = trimmed(after);
    let names = other.split(' ').count() <= 4
        && !commands(&other)
        && deed(&other).is_none()
        && !is("w.tail", &plain(&other));
    names.then(|| phrase(said.lang, said.kind, &other))
}

fn surest(patterns: impl Iterator<Item = &'static Pattern>, text: &str) -> Option<Request> {
    let original: Vec<char> = text.chars().collect();
    let low: Vec<char> = original.iter().map(|&c| fold(c)).collect();
    let home = guess(text);
    let mut best: Option<Match> = None;
    for pattern in patterns {
        if let Some((found, _)) = &best {
            if pattern.weight < found.weight || found.lang == home {
                break;
            }
            if pattern.lang != home {
                continue;
            }
        }
        let mut spans = Vec::new();
        if fit(&pattern.segs, &low, 0, &mut spans) {
            best = Some((pattern, spans));
        }
    }
    best.map(|(pattern, spans)| Request {
        kind: pattern.key,
        lang: pattern.lang,
        weight: pattern.weight,
        slots: spans
            .into_iter()
            .map(|(slot, a, b)| {
                let said: String = original[a..b].iter().collect();
                (slot, said.trim().to_string())
            })
            .collect(),
    })
}

/// The end of the request, without the full stop a transcript adds. Quoted
/// text keeps its own.
fn stopped(text: &str) -> &str {
    let t = text.trim().trim_start_matches(['¿', '¡']);
    t.trim_end_matches(['.', '!', '?', '。', '！', '？'])
        .trim_end()
}

/// Whether the words name an act of their own, not only a choice.
pub fn commands(text: &str) -> bool {
    read(text).is_some_and(|r| r.kind != "pick")
}

/// What a few words mean to work that is waiting or under way.
#[derive(Debug, PartialEq, Eq)]
pub enum Said {
    /// A sound made while thinking.
    Nothing,
    Stop,
    Yes,
    No,
    /// "No, ..." with what is wanted instead.
    Instead(String),
    /// Answered in words; nothing is done.
    Question,
    Request,
}

pub fn heard(text: &str) -> Said {
    let whole = plain(stopped(text)).replace([',', '，'], " ");
    let said = whole.split_whitespace().collect::<Vec<_>>().join(" ");
    let halts = |s: &str| is("w.stop", s) || is("w.cancel", s);
    if said.is_empty() {
        return Said::Nothing;
    }
    if halts(&said) {
        return Said::Stop;
    }
    if is("w.yes", &said) {
        return Said::Yes;
    }
    if is("w.no", &said) {
        return Said::No;
    }
    if is("w.filler", &said) {
        return Said::Nothing;
    }
    if let Some((first, rest)) = said.split_once(' ') {
        // "Don't stop." asks for nothing new.
        if first.starts_with("don") && halts(rest.trim_start_matches("t ")) {
            return Said::Nothing;
        }
        if is("w.no", first) {
            return if halts(rest) {
                Said::Stop
            } else if rest.starts_with("don") || is("w.cancel", rest) {
                Said::No
            } else {
                let after = text.split_once([' ', ',', '，']).map_or("", |(_, r)| r);
                let after = after.trim_start_matches([' ', ',']);
                Said::Instead(stopped(after).trim_end_matches(" instead").to_string())
            };
        }
    }
    if answer_only(text) || read(text).is_some_and(|r| r.kind == "status") {
        return Said::Question;
    }
    Said::Request
}

/// Letters some keyboards and recognisers send in two parts, put together.
pub(crate) fn composed(text: &str) -> String {
    const ACCENTS: &[(char, &str, &str)] = &[
        ('\u{301}', "aeioucnszAEIOUCNSZ", "áéíóúćńśźÁÉÍÓÚĆŃŚŹ"),
        ('\u{303}', "nN", "ñÑ"),
        ('\u{300}', "aeuAEU", "àèùÀÈÙ"),
        ('\u{302}', "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
        ('\u{308}', "uU", "üÜ"),
        ('\u{307}', "zZ", "żŻ"),
        ('\u{328}', "aeAE", "ąęĄĘ"),
        ('\u{327}', "cC", "çÇ"),
    ];
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    for c in text.chars() {
        let last = out.last().copied();
        let joined = last.and_then(|p| {
            let at =
                |base: u32, len: u32, c: char| (c as u32).checked_sub(base).filter(|i| *i < len);
            // Hangul: a leading consonant and a vowel, then an ending.
            if let (Some(l), Some(v)) = (at(0x1100, 19, p), at(0x1161, 21, c)) {
                return char::from_u32(0xac00 + (l * 21 + v) * 28);
            }
            if let (Some(lv), Some(t)) = (at(0xac00, 11172, p), at(0x11a7, 28, c)) {
                if lv % 28 == 0 && t > 0 {
                    return char::from_u32(p as u32 + t);
                }
            }
            let (_, bases, whole) = ACCENTS.iter().find(|(mark, ..)| *mark == c)?;
            whole.chars().nth(bases.chars().position(|b| b == p)?)
        });
        match joined {
            Some(j) => {
                out.pop();
                out.push(j);
            }
            None => out.push(c),
        }
    }
    out.into_iter().collect()
}

/// What kind of request this is, or `None` when no pattern covers it.
pub(super) fn read(text: &str) -> Option<Request> {
    let put = composed(text);
    let whole = put.trim();
    let text = stopped(&put);
    // "press !": a mark standing alone is the thing named.
    if let Some((_, mark)) = whole.rsplit_once(' ') {
        if mark.len() == 1 && mark.chars().all(|c| c.is_ascii_punctuation()) {
            if let Some(found) = exact(whole).filter(|r| r.kind == "press" && r.slot('x') == mark) {
                return Some(found);
            }
        }
    }
    let raw = exact(text);
    // Text to be typed keeps its own full stop and polite words.
    if raw.as_ref().is_some_and(|r| literal(r.kind)) {
        return exact(whole).filter(|r| literal(r.kind)).or(raw);
    }
    let led = led(whole);
    if led != whole {
        if let Some(found) = exact(led).filter(|r| literal(r.kind)) {
            return Some(found);
        }
    }
    let short = trimmed(text);
    if short != text {
        if let Some(found) = exact(&short) {
            // A pattern that says the last word itself means more than the same
            // word dropped as politeness: "켜줘" opens, "켜" turns on.
            let held = |r: &Request| r.slots.iter().map(|(_, s)| s.len()).sum::<usize>();
            return match raw {
                Some(raw) if held(&raw) <= held(&found) => Some(raw),
                _ => Some(found),
            };
        }
    }
    if raw.is_some() {
        return raw;
    }
    // A verb heard one letter wrong.
    let (first, rest) = short.split_once(' ')?;
    let said = folded(first);
    // "there's" is not "where's" misheard: a shortened word is as written.
    if said.chars().count() < 4 || !meanings(&said).is_empty() || said.contains(['\'', '’']) {
        return None;
    }
    let verb = book().patterns.iter().find_map(|p| match p.segs.first() {
        Some(Seg::Lit(lit)) if lit.last() == Some(&' ') => {
            let verb: String = lit[..lit.len() - 1].iter().collect();
            (!verb.contains(' ') && verb.chars().count() >= 4 && edits(&said, &verb) == 1)
                .then_some(verb)
        }
        _ => None,
    })?;
    exact(&format!("{verb} {rest}"))
}

/// Changes of one letter, or two letters swapped, from `a` to `b`.
pub(super) fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 2 {
        return 3;
    }
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let swap = usize::from(a[i - 1] != b[j - 1]);
            let mut cost = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + swap);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                cost = cost.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = cost;
        }
    }
    rows[a.len()][b.len()]
}

/// Whether the request asks something: it opens with a word that asks, holds
/// one where a language puts it elsewhere, or ends in a question mark without
/// being worded as a command ("can you press save?" is one, and acts). A
/// request that asks is answered in words; no model is given anything to press
/// for it.
pub(super) fn asks(text: &str) -> bool {
    let text = text.trim();
    let request = read(text);
    let worded = request.as_ref().map(|r| r.kind);
    // Text to type, send or look for may itself be a question.
    if request
        .as_ref()
        .is_some_and(|r| literal(r.kind) || matches!(r.kind, "find_text" | "web"))
    {
        return false;
    }
    let low = folded(&trimmed(text));
    // "can you tell me" is itself the question, before the polite words go.
    let whole = folded(text);
    let opens = all("w.asks").any(|w| {
        let both: &[&String] = if w.contains(' ') {
            &[&low, &whole]
        } else {
            &[&low]
        };
        both.iter().any(|said| {
            said.strip_prefix(w)
                .is_some_and(|r| r.is_empty() || r.starts_with([' ', '?', '\'']))
        })
    });
    if opens || all("w.asking").any(|w| low.contains(w)) || low.starts_with('¿') && worded.is_none()
    {
        return true;
    }
    let marked = text.ends_with(['?', '？']);
    // "could you duplicate this file?" asks for the doing; "can you tell me"
    // asks to be told.
    let politely = all("w.polite").any(|w| {
        folded(text)
            .strip_prefix(w)
            .and_then(|r| r.strip_prefix(' '))
            .is_some_and(|r| !all("w.tell").any(|t| r.starts_with(t)))
    });
    marked
        && !politely
        && matches!(
            worded,
            None | Some(
                "ask"
                    | "sum"
                    | "screen"
                    | "state"
                    | "reads"
                    | "where"
                    | "pointwhat"
                    | "status"
                    | "doing"
                    | "pick"
            )
        )
}

/// Whether a model may only answer in words: the request asks, or it ends in a
/// question mark and no rule could act on it.
pub(super) fn answer_only(text: &str) -> bool {
    asks(text) || text.trim().ends_with(['?', '？'])
}

/// Whether what follows could begin a request of its own.
fn begins(text: &str) -> bool {
    let low = folded(text);
    let verb_first = book().patterns.iter().any(|p| match p.segs.first() {
        Some(Seg::Lit(lit)) => {
            let lit: String = lit.iter().collect();
            if p.segs.len() == 1 {
                // A whole command of its own: "paste".
                low.strip_prefix(&lit).is_some_and(|r| {
                    r.is_empty() || r.starts_with([' ', ',', ';']) || lit.chars().any(wide)
                })
            } else {
                low.starts_with(&lit)
            }
        }
        _ => false,
    });
    // Where the verb comes last, the whole part has to be read.
    verb_first || (text.chars().any(wide) && read(text).is_some_and(|r| r.kind != "pick"))
}

/// Drops what the speaker took back: "click Next, no, Back" is "click Back".
pub(super) fn corrected(request: &str) -> String {
    // "Actually, open Notes" takes back nothing that was said.
    let request = match request.split_once(',') {
        Some((first, rest)) if is("w.correct_lead", &plain(first)) => rest.trim(),
        _ => request,
    };
    let low: Vec<char> = request.chars().map(fold).collect();
    // A marker after a comma with nothing behind it breaks off a whole command.
    let tail = plain(request);
    if all("w.correct").any(|m| {
        let m = m.trim_matches([',', '，', ' ']);
        tail.strip_suffix(m)
            .and_then(|r| r.trim_end().strip_suffix([',', '，']))
            .is_some_and(|r| read(r).is_some_and(|r| !literal(r.kind)))
    }) {
        return String::new();
    }
    if read(request).is_some_and(|r| matches!(r.kind, "actually" | "other" | "tell" | "answer")) {
        return request.to_string();
    }
    let chars: Vec<char> = request.chars().collect();
    let cut = all("w.correct")
        .filter_map(|marker| {
            let marker: Vec<char> = marker.chars().collect();
            let at = (1..low.len().saturating_sub(marker.len()))
                .rev()
                .find(|&i| low[i..].starts_with(&marker))?;
            Some((at, at + marker.len()))
        })
        .max_by_key(|(a, b)| (b - a, *a))
        // "turn on wifi no turn it off": a bare "no" before a new command.
        .or_else(|| {
            let marker: Vec<char> = " no ".chars().collect();
            let at = (1..low.len().saturating_sub(marker.len()))
                .rev()
                .find(|&i| low[i..].starts_with(&marker))?;
            let head: String = chars[..at].iter().collect();
            let rest: String = chars[at + marker.len()..].iter().collect();
            (begins(&rest) && read(&head).is_some_and(|r| !literal(r.kind)))
                .then_some((at, at + marker.len()))
        });
    let Some((end, next)) = cut else {
        return request.to_string();
    };
    let before: String = chars[..end].iter().collect();
    let after: String = chars[next..].iter().collect();
    let mut after = after.trim_matches([' ', ',', '，', '.']);
    for lead in all("w.instead") {
        if folded(after).starts_with(&format!("{lead} ")) {
            after = after[after
                .char_indices()
                .nth(lead.chars().count() + 1)
                .map_or(0, |(i, _)| i)..]
                .trim();
        }
    }
    if let Some(rest) = folded(after).strip_suffix(" instead") {
        after = &after[..after
            .char_indices()
            .nth(rest.chars().count())
            .map_or(after.len(), |(i, _)| i)];
    }
    let quotes = before.chars().map(fold).filter(|&c| c == '"').count();
    if after.is_empty() || quotes % 2 == 1 {
        return request.to_string();
    }
    if is("w.cancel", &plain(after)) {
        return after.to_string();
    }
    // It is the last thing said that is taken back.
    let mut parts = split(&before);
    let last = parts.pop().unwrap_or_default();
    // What came before it stays as it was written.
    let kept = before.rfind(&last).map_or("", |at| &before[..at]);
    let kept = kept.to_string();
    let before = last;
    let Some(earlier) = read(&before) else {
        return request.to_string();
    };
    if literal(earlier.kind) && earlier.kind != "set" {
        return request.to_string();
    }
    // "click Reply, no, Forward": one word after a name is another name, even
    // where it is also a command.
    let renamed = earlier.kind == "press" && !after.contains(' ');
    if !renamed && read(after).is_some_and(|r| r.kind != "pick") {
        return format!("{kept}{after}");
    }
    // "on, no, off": the state changes and the name stays.
    if matches!(earlier.kind, "on" | "off") {
        let state = plain(after);
        // "turn wifi on, no, off" keeps its own wording.
        for (said, other) in [(" on", " off"), (" off", " on")] {
            if let Some(head) = before.strip_suffix(said) {
                if state == other.trim() {
                    return format!("{kept}{head}{other}");
                }
            }
        }
        for (kind, list) in [("on", "w.on"), ("off", "w.off")] {
            if is(list, &state) {
                return format!("{kept}{}", phrase(earlier.lang, kind, earlier.slot('x')));
            }
        }
    }
    // The verb carries over to the new name.
    let name = earlier.slot('x');
    match before.rfind(name) {
        Some(at) if !name.is_empty() => {
            format!(
                "{kept}{}{after}{}",
                &before[..at],
                &before[at + name.len()..]
            )
        }
        _ => format!("{kept}{after}"),
    }
}

/// Kinds of application a request can be made in without it being in front.
const APPS: &[&str] = &[
    "calculator",
    "browser",
    "files",
    "mail",
    "music",
    "photos",
    "calendar",
    "notes",
    "editor",
];

/// Every name of those applications, in every language.
fn applications() -> impl Iterator<Item = &'static str> {
    book()
        .meanings
        .iter()
        .filter(|(_, things)| things.iter().any(|t| APPS.contains(t)))
        .map(|(name, _)| name.as_str())
}

/// "press 7 in the calculator": which of `names` the request is to be done in,
/// and the request without it.
pub(super) fn inside<'a>(
    text: &str,
    names: impl Iterator<Item = &'a str>,
) -> Option<(String, String, usize)> {
    let text = stopped(text);
    // "type hello in notes" names a field, not where to go.
    if read(text).is_some_and(|r| matches!(r.kind, "write_in" | "seek" | "run" | "set")) {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let low: String = chars.iter().map(|&c| fold(c)).collect();
    let len = chars.len();
    let take = |a: usize, b: usize| -> String { chars[a..b].iter().collect() };
    let mut best: Option<(usize, String, String, usize)> = None;
    for name in names.filter(|n| !n.is_empty() && low.contains(*n)) {
        for (tongue, lang) in book().langs.iter().enumerate() {
            for form in lang.lists.get("w.inside").into_iter().flatten() {
                let whole = form.replace("{x}", name);
                let size = whole.chars().count();
                if size >= len || best.as_ref().is_some_and(|b| b.0 >= size) {
                    continue;
                }
                let wide_end = |c: Option<char>| c.is_some_and(wide);
                let rest = if low.starts_with(&whole)
                    && low[whole.len()..].starts_with(|c: char| c == ' ' || c == ',' || wide(c))
                {
                    take(size, len)
                } else if low.ends_with(&whole)
                    && (low[..low.len() - whole.len()].ends_with([' ', ','])
                        || wide_end(whole.chars().next()))
                {
                    take(0, len - size)
                } else {
                    continue;
                };
                let rest = rest.trim_matches([' ', ',', '，']).to_string();
                if !rest.is_empty() {
                    best = Some((size, name.to_string(), rest, tongue));
                }
            }
        }
    }
    best.map(|(_, name, rest, tongue)| (name, rest, tongue))
}

/// A request made of kind `kind` about `name`, as one language says it.
pub(super) fn phrase(tongue: usize, kind: &str, name: &str) -> String {
    let found = book()
        .patterns
        .iter()
        .filter(|p| p.lang == tongue && p.key == kind)
        .min_by_key(|p| p.weight);
    let Some(pattern) = found else {
        return format!("open {name}");
    };
    pattern
        .segs
        .iter()
        .map(|s| match s {
            Seg::Lit(l) => l.iter().collect(),
            Seg::Slot(_) => name.to_string(),
        })
        .collect()
}

/// An application named beside a request is opened, or brought to the front,
/// before the request is done in it.
fn placed(part: String) -> Vec<String> {
    match inside(&part, applications()) {
        Some((name, rest, tongue)) if read(&rest).is_some() => {
            vec![phrase(tongue, "open", &name), rest]
        }
        _ => vec![part],
    }
}

/// Splits a compound request into its parts. Quoted text is never split, and a
/// message for an agent is taken whole.
pub fn split(request: &str) -> Vec<String> {
    let mut rest = corrected(&spaced(composed(request).trim()));
    // A sound made while thinking, or a request taken back, asks for nothing.
    let said = plain(&rest);
    if is("w.filler", &said) || is("w.cancel", &said) {
        return Vec::new();
    }
    let mut parts = Vec::new();
    // Verb-linking forms become two imperatives.
    for pair in all("w.chain") {
        if let Some((linked, plain)) = pair.split_once(" > ") {
            rest = rest.replace(&format!("{linked} "), &format!("{plain}; "));
        }
    }
    'parts: loop {
        if read(&rest).is_some_and(|r| matches!(r.kind, "tell" | "answer" | "actually" | "other")) {
            break;
        }
        let chars: Vec<char> = rest.chars().collect();
        let low: Vec<char> = chars.iter().map(|&c| fold(c)).collect();
        let mut quoted = false;
        let mut cut = None;
        'scan: for i in 1..low.len() {
            if low[i - 1] == '"' {
                quoted = !quoted;
            }
            if quoted {
                continue;
            }
            for (key, sure) in [("w.then", true), ("w.and", false)] {
                for joint in all(key) {
                    // Spaced words are joined with spaces around them.
                    let mut with: Vec<char> = Vec::new();
                    let bare = joint.trim();
                    if bare.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') {
                        with.push(' ');
                    }
                    with.extend(bare.chars());
                    if bare.chars().any(|c| c.is_alphabetic() && !wide(c)) {
                        with.push(' ');
                    }
                    if !low[i..].starts_with(&with) {
                        continue;
                    }
                    // English pronoun "I" is never Polish conjunction "i".
                    if bare == "i" && chars.get(i + 1) == Some(&'I') {
                        continue;
                    }
                    let after: String = chars[i + with.len()..].iter().collect();
                    let after = after.trim();
                    let before: String = chars[..i].iter().collect();
                    // A period only splits when what precedes it already makes a request
                    // on its own without a longer pattern matching across the period.
                    if bare == "."
                        && read(&rest)
                            .is_some_and(|whole| read(&before).is_none_or(|part| whole.weight > part.weight))
                    {
                        continue;
                    }
                    if let Some(other) = Some(key)
                        .filter(|k| *k == "w.and" && !after.is_empty())
                        .and_then(|_| shared(&before, after))
                    {
                        parts.push(before);
                        rest = other;
                        continue 'parts;
                    }
                    // "abre Safari y Notas": the verb is said once.
                    if key == "w.and" && !after.is_empty() && !begins(after) {
                        let named = || applications().any(|a| a == plain(after));
                        let carried = read(&before).filter(|r| match r.kind {
                            "open" => named(),
                            "on" | "off" => after.split(' ').count() <= 2,
                            _ => false,
                        });
                        if let Some(said) = carried {
                            parts.push(before);
                            rest = phrase(said.lang, said.kind, after);
                            continue 'parts;
                        }
                    }
                    // "Oak Road in the street field and Berlin in the city field".
                    if key == "w.and"
                        && read(&before).is_some_and(|r| r.kind == "write_in")
                        && into_field(after).is_some()
                    {
                        cut = Some((i, i + with.len()));
                        break 'scan;
                    }
                    if !after.is_empty() && (sure || begins(after) || apart(&before, after)) {
                        cut = Some((i, i + with.len()));
                        break 'scan;
                    }
                }
            }
        }
        let Some((end, next)) = cut else {
            break;
        };
        parts.push(chars[..end].iter().collect::<String>());
        rest = chars[next..].iter().collect::<String>().trim().to_string();
    }
    parts.push(rest);
    // "Please, open it" asks one thing: the polite word is not a request.
    if parts.len() > 1 {
        parts.retain(|p| {
            let said = plain(p);
            !is("w.lead", &said) && !is("w.filler", &said)
        });
    }
    parts
        .into_iter()
        .map(|p| p.trim().trim_end_matches([',', '，', ';']).to_string())
        .filter(|p| !p.is_empty())
        .flat_map(told)
        .flat_map(placed)
        .collect()
}

/// "Make a note that says X" makes the note, then types X, and so does "take a
/// note: X". A description of what to write ("something polite") is left whole.
fn told(part: String) -> Vec<String> {
    let chars: Vec<char> = part.chars().collect();
    let low: String = chars.iter().map(|&c| fold(c)).collect();
    let verb = led(&low).split(' ').next().unwrap_or_default();
    for (tongue, lang) in book().langs.iter().enumerate() {
        let words = |key: &str| lang.lists.get(key).map(Vec::as_slice).unwrap_or_default();
        let named = |head: &str| {
            words("w.in_notes")
                .iter()
                .any(|w| head.ends_with(w.as_str()))
        };
        if let Some((head, _)) = low.split_once(": ").filter(|(head, _)| named(head)) {
            let at = head.chars().count();
            let after: String = chars[at + 2..].iter().collect();
            if words("w.jot")
                .iter()
                .chain(words("w.make"))
                .any(|w| w == verb)
            {
                if let Some(make) = words("w.new_note").first() {
                    return vec![make.clone(), phrase(tongue, "write", after.trim())];
                }
            }
        }
        if !words("w.make").iter().any(|w| w == verb) {
            continue;
        }
        for says in words("w.says") {
            let Some(at) = low.find(&format!(" {says} ")) else {
                continue;
            };
            let at = low[..at].chars().count();
            let before: String = chars[..at].iter().collect();
            let after: String = chars[at + says.chars().count() + 2..].iter().collect();
            let after = after.trim();
            let first = plain(after.split(' ').next().unwrap_or_default());
            if !after.is_empty() && !words("w.any").contains(&first) {
                return vec![before, phrase(tongue, "write", after)];
            }
        }
    }
    vec![part]
}
