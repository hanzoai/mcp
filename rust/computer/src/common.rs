//! Rules the macOS and Windows halves share. No platform calls, so the tests in
//! `tests/pure.rs` run them on any host.

use crate::{Element, Rect, Role};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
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
#[cfg_attr(windows, allow(dead_code))]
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

/// Values that stay good until a stated time, so that reading an unchanged
/// window again does not walk it again.
pub struct Cache<K, V> {
    map: HashMap<K, Entry<V>>,
}

struct Entry<V> {
    /// [`Changes::stamp`] from before the value was read.
    stamp: u64,
    until: Instant,
    value: V,
}

impl<K: Eq + Hash, V: Clone> Cache<K, V> {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }
    /// The value and the stamp it was put with, while it has not expired.
    pub fn get(&self, key: &K, now: Instant) -> Option<(u64, V)> {
        self.map
            .get(key)
            .filter(|e| now < e.until)
            .map(|e| (e.stamp, e.value.clone()))
    }
    pub fn put(&mut self, key: K, value: V, stamp: u64, now: Instant, ttl: Duration) {
        self.map.retain(|_, e| now < e.until);
        let until = now + ttl;
        self.map.insert(
            key,
            Entry {
                stamp,
                until,
                value,
            },
        );
    }
    pub fn clear(&mut self) {
        self.map.clear();
    }
}

/// What the event listeners have seen, numbered so a reader can ask whether
/// anything happened since it looked.
#[derive(Default)]
pub struct Changes {
    state: Mutex<Seen>,
    woken: Condvar,
}

#[derive(Default)]
struct Seen {
    at: u64,
    /// The last change in each process.
    by_pid: HashMap<u32, u64>,
    /// The person's last use of the mouse or keyboard.
    person: u64,
}

impl Changes {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        // A panic while counting leaves counts that are still usable.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// A window, control or text of this process changed.
    pub fn changed(&self, pid: u32) {
        let mut seen = self.seen();
        seen.at += 1;
        let at = seen.at;
        seen.by_pid.insert(pid, at);
        self.woken.notify_all();
    }
    /// The person used the mouse or keyboard.
    pub fn person(&self) {
        let mut seen = self.seen();
        seen.at += 1;
        seen.person = seen.at;
        self.woken.notify_all();
    }
    pub fn stamp(&self) -> u64 {
        self.seen().at
    }
    /// Neither the process nor the person has done anything since `stamp`.
    pub fn quiet(&self, pid: u32, stamp: u64) -> bool {
        let seen = self.seen();
        seen.person <= stamp && seen.by_pid.get(&pid).is_none_or(|&at| at <= stamp)
    }
    /// Sleeps until something has happened since `stamp`; false when `within`
    /// passed first.
    pub fn wait(&self, stamp: u64, within: Duration) -> bool {
        let (seen, _) = self
            .woken
            .wait_timeout_while(self.seen(), within, |s| s.at <= stamp)
            .unwrap_or_else(PoisonError::into_inner);
        seen.at > stamp
    }
}

/// The text that names a switch with no name of its own: of the texts before it
/// on its line, the nearest.
pub fn line_label<'a>(
    control: Rect,
    texts: impl Iterator<Item = (&'a str, Rect)>,
) -> Option<&'a str> {
    let middle = control.center().1;
    texts
        .filter(|(_, r)| r.x < control.x && (r.center().1 - middle).abs() <= (control.h / 2).max(6))
        .max_by_key(|(_, r)| r.x + r.w)
        .map(|(text, _)| text)
}

/// Give each switch that has no name the text before it on its line, among
/// those held by the same things.
pub fn label_switches(elements: &mut [Element]) {
    for at in 0..elements.len() {
        let (before, rest) = elements.split_at_mut(at);
        let switch = &mut rest[0];
        if !switch.name.is_empty() || switch.on.is_none() {
            continue;
        }
        let texts = before
            .iter()
            .filter(|t| t.role == Role::Text && t.within == switch.within)
            .map(|t| (t.name.as_str(), t.rect));
        if let Some(name) = line_label(switch.rect, texts) {
            switch.name = name.to_string();
        }
    }
}

/// Which applications or windows are listened to. Each is asked once, and one
/// that refused is asked again only after it comes to the front, so no call
/// ever waits on it twice.
#[derive(Default)]
pub struct Subscriptions<K> {
    /// True once it has taken the subscription.
    asked: HashMap<K, bool>,
    refused: HashSet<K>,
    front: Option<K>,
}

impl<K: Copy + Eq + Hash> Subscriptions<K> {
    /// Whether to subscribe now; it counts as asked from here on.
    pub fn want(&mut self, key: K) -> bool {
        if self.refused.contains(&key) || self.asked.contains_key(&key) {
            return false;
        }
        self.asked.insert(key, false);
        true
    }
    pub fn answered(&mut self, key: K, took: bool) {
        // One forgotten meanwhile stays forgotten.
        if let Some(state) = self.asked.get_mut(&key) {
            if took {
                *state = true;
            } else {
                self.asked.remove(&key);
                self.refused.insert(key);
            }
        }
    }
    pub fn heard(&self, key: K) -> bool {
        self.asked.get(&key) == Some(&true)
    }
    /// Nothing is listened to or about to be.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn none(&self) -> bool {
        self.asked.is_empty()
    }
    pub fn front(&mut self, key: K) {
        if self.front != Some(key) {
            self.front = Some(key);
            self.refused.remove(&key);
        }
    }
    /// Forget those that are gone, and hand them back.
    pub fn keep(&mut self, alive: impl Fn(K) -> bool) -> Vec<K> {
        self.refused.retain(|&k| alive(k));
        let gone: Vec<K> = self.asked.keys().copied().filter(|&k| !alive(k)).collect();
        for key in &gone {
            self.asked.remove(key);
        }
        gone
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

/// A picture as blue, green, red and alpha bytes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Bgra<'a> {
    pub bytes: &'a [u8],
    /// Bytes from one row to the next.
    pub stride: usize,
    pub w: usize,
    pub h: usize,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Bgra<'_> {
    /// Fill a `w` by `h` part of `rgba`, rows `stride` bytes apart, from the
    /// pixels starting at (`x`, `y`), `step` of them to each one written. A
    /// whole step averages them; what lies past an edge repeats it.
    pub fn scaled(
        &self,
        (x, y): (usize, usize),
        step: f64,
        rgba: &mut [u8],
        stride: usize,
        (w, h): (usize, usize),
    ) {
        if self.w == 0 || self.h == 0 || w == 0 {
            return;
        }
        let whole = if step >= 1.0 && step.fract() == 0.0 {
            step as usize
        } else {
            1
        };
        let place =
            |i: usize, start: usize, end: usize| (start + (i as f64 * step) as usize).min(end - 1);
        for (row, out) in rgba.chunks_mut(stride).take(h).enumerate() {
            let top = place(row, y, self.h);
            let line = |at: usize| &self.bytes[at.min(self.h - 1) * self.stride..][..self.w * 4];
            let (out, _) = out[..w * 4].as_chunks_mut::<4>();
            let order = |[b, g, r, a]: [u8; 4]| [r, g, b, a];
            if step == 1.0 && x + w <= self.w {
                let (from, _) = line(top)[x * 4..][..w * 4].as_chunks::<4>();
                for (to, from) in out.iter_mut().zip(from) {
                    *to = order(*from);
                }
            } else if whole == 2 && x + 2 * w <= self.w {
                let (a, _) = line(top)[x * 4..][..w * 8].as_chunks::<8>();
                let (b, _) = line(top + 1)[x * 4..][..w * 8].as_chunks::<8>();
                for ((to, a), b) in out.iter_mut().zip(a).zip(b) {
                    let mean = |c: usize| {
                        let four = [a[c], a[c + 4], b[c], b[c + 4]];
                        ((four.iter().map(|&v| u16::from(v)).sum::<u16>() + 2) / 4) as u8
                    };
                    *to = order([mean(0), mean(1), mean(2), mean(3)]);
                }
            } else {
                for (column, to) in out.iter_mut().enumerate() {
                    let at = place(column, x, self.w) * 4;
                    let from = &line(top)[at..at + 4];
                    *to = order([from[0], from[1], from[2], from[3]]);
                }
            }
        }
    }
}

/// How far the pointer may drift from where it rests before moving it, or
/// scrolling, counts as the person taking over. Keys and buttons always count.
const DRIFT: i64 = 12;

/// Where the pointer was left: by our own input, or by the person's last
/// counted move.
#[derive(Default)]
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub struct Rest(std::sync::atomic::AtomicU64);

#[cfg_attr(target_os = "linux", allow(dead_code))]
impl Rest {
    pub fn set(&self, x: i32, y: i32) {
        let both = u64::from(x as u32) << 32 | u64::from(y as u32);
        self.0.store(both, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the pointer at (`x`, `y`) has left its resting place; it then
    /// rests there.
    pub fn left(&self, x: i32, y: i32) -> bool {
        let both = self.0.load(std::sync::atomic::Ordering::Relaxed);
        let across = i64::from(x) - i64::from((both >> 32) as u32 as i32);
        let down = i64::from(y) - i64::from(both as u32 as i32);
        let left = across * across + down * down > DRIFT * DRIFT;
        if left {
            self.set(x, y);
        }
        left
    }
}
