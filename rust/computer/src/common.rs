//! Rules the macOS and Windows halves share. No platform calls, so the tests in
//! `tests/pure.rs` run them on any host.

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

/// An element or window id from a process and the platform's own identity
/// for the object inside it. 53 bits, the integers JSON keeps exact in
/// JavaScript.
pub fn id(pid: u32, identity: u64) -> u64 {
    let mut z = identity ^ (u64::from(pid)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) & ((1 << 53) - 1)
}

/// The last `count` characters of `text`.
pub fn tail(text: &str, count: usize) -> String {
    if count == 0 {
        return String::new();
    }
    match text.char_indices().rev().nth(count - 1) {
        Some((at, _)) => text[at..].to_string(),
        None => text.to_string(),
    }
}

/// Text to be typed: runs of characters, and the two keys that applications
/// (terminals above all) expect as keys rather than as characters.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Text(&'a str),
    Return,
    Tab,
}

pub fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let key = match c {
            '\n' | '\r' => Piece::Return,
            '\t' => Piece::Tab,
            _ => continue,
        };
        if start < at {
            out.push(Piece::Text(&text[start..at]));
        }
        out.push(key);
        start = at + 1;
        if c == '\r' && matches!(chars.peek(), Some((_, '\n'))) {
            chars.next();
            start += 1;
        }
    }
    if start < text.len() {
        out.push(Piece::Text(&text[start..]));
    }
    out
}

/// UTF-16 units in runs of at most `max` (at least 2), never splitting a pair.
pub fn chunks(text: &str, max: usize) -> Vec<Vec<u16>> {
    let max = max.max(2);
    let mut out = Vec::new();
    let mut run: Vec<u16> = Vec::with_capacity(max);
    let mut buf = [0u16; 2];
    for c in text.chars() {
        let units = c.encode_utf16(&mut buf);
        if run.len() + units.len() > max {
            out.push(std::mem::replace(&mut run, Vec::with_capacity(max)));
        }
        run.extend_from_slice(units);
    }
    if !run.is_empty() {
        out.push(run);
    }
    out
}

/// What an `Act::Open` target names.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Url,
    Path,
    /// A reverse-DNS application identifier.
    Bundle,
    Name,
}

pub fn target(text: &str) -> Target {
    let scheme = text.split_once(':').map(|(s, _)| s);
    if text.contains("://") || matches!(scheme, Some("mailto" | "tel" | "file")) {
        return Target::Url;
    }
    let drive =
        text.len() > 2 && text.as_bytes()[1] == b':' && text.as_bytes()[0].is_ascii_alphabetic();
    if drive || text.starts_with('/') || text.starts_with("~/") || text.contains('\\') {
        return Target::Path;
    }
    let reverse = text.split('.').count() >= 3
        && text.split('.').all(|part| !part.is_empty())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if reverse {
        Target::Bundle
    } else {
        Target::Name
    }
}

/// Values that stay good for a short while, so that back-to-back reads of one
/// window do not walk it twice. Any act clears it.
pub struct Cache<K, V> {
    ttl: Duration,
    map: HashMap<K, (Instant, V)>,
}

impl<K: Eq + Hash, V: Clone> Cache<K, V> {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            map: HashMap::new(),
        }
    }
    pub fn get(&self, key: &K, now: Instant) -> Option<V> {
        self.map
            .get(key)
            .filter(|(at, _)| now.saturating_duration_since(*at) < self.ttl)
            .map(|(_, v)| v.clone())
    }
    pub fn put(&mut self, key: K, value: V, now: Instant) {
        let ttl = self.ttl;
        self.map
            .retain(|_, (at, _)| now.saturating_duration_since(*at) < ttl);
        self.map.insert(key, (now, value));
    }
    pub fn clear(&mut self) {
        self.map.clear();
    }
}

/// Which terminals each tab holds. A tab bar only exposes the selected tab's
/// content, so the pairing is learned while a tab is selected and kept.
#[derive(Default)]
pub struct Tabs {
    seen: HashMap<u64, Vec<u64>>,
}

impl Tabs {
    /// `tabs` is one window's tab bar as (tab, selected); `visible` the
    /// terminals in that window now.
    pub fn learn(&mut self, tabs: &[(u64, bool)], visible: &[u64]) {
        let mut selected = tabs.iter().filter(|(_, on)| *on);
        if let (Some((tab, _)), None) = (selected.next(), selected.next()) {
            if !visible.is_empty() {
                // A terminal belongs to one tab: a reused identity moves.
                for held in self.seen.values_mut() {
                    held.retain(|t| !visible.contains(t));
                }
                self.seen.insert(*tab, visible.to_vec());
            }
        }
    }
    pub fn terminals(&self, tab: u64) -> &[u64] {
        self.seen.get(&tab).map_or(&[], Vec::as_slice)
    }
    pub fn tab_of(&self, terminal: u64) -> Option<u64> {
        self.seen
            .iter()
            .find(|(_, t)| t.contains(&terminal))
            .map(|(tab, _)| *tab)
    }
}
