//! Pure-Rust phonetic skeleton (simplified Double-Metaphone), stack-allocated
//! bounded Damerau-Levenshtein distance, and protected common-English lexicon.

/// Simplified pure-Rust Double-Metaphone phonetic skeleton returning
/// `(primary, optional_alternate)` uppercase ASCII keys.
pub fn double_metaphone_simplified(word: &str) -> (String, Option<String>) {
    let bytes: Vec<u8> = word
        .bytes()
        .filter(|b| b.is_ascii_alphabetic())
        .map(|b| b.to_ascii_lowercase())
        .collect();
    let n = bytes.len();
    if n == 0 {
        return (String::new(), None);
    }

    let mut pri = String::with_capacity(8);
    let mut alt = String::with_capacity(8);
    let mut has_alt = false;
    let mut i = 0usize;

    let push_both = |p: &mut String, a: &mut String, ch: char| {
        if p.as_bytes().last() != Some(&(ch as u8)) && p.len() < 8 {
            p.push(ch);
        }
        if a.as_bytes().last() != Some(&(ch as u8)) && a.len() < 8 {
            a.push(ch);
        }
    };

    // Leading silent prefixes: kn, gn, pn, wr, ps.
    if n >= 2
        && matches!(
            (bytes[0], bytes[1]),
            (b'k', b'n') | (b'g', b'n') | (b'p', b'n') | (b'w', b'r') | (b'p', b's')
        )
    {
        i = 1;
    }

    if i == 0 && is_vowel(bytes[0]) {
        push_both(&mut pri, &mut alt, 'A');
        i = 1;
    }

    while i < n && pri.len() < 8 {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        let next2 = bytes.get(i + 2).copied();

        match c {
            b'a' | b'e' | b'i' | b'o' | b'u' | b'y' => {
                i += 1;
            }
            b'b' | b'p' => {
                if c == b'p' && next == Some(b'h') {
                    push_both(&mut pri, &mut alt, 'F');
                    i += 2;
                } else {
                    push_both(&mut pri, &mut alt, 'P');
                    i += 1;
                }
            }
            b'c' => {
                if next == Some(b'h') {
                    // Word-final or Greek-style `ch` (e.g. "zach", "tech") -> K primary, X alt.
                    let k_primary = i + 2 == n || (i > 0 && is_vowel(bytes[i - 1]));
                    if k_primary {
                        push_distinct(&mut pri, 'K');
                        push_distinct(&mut alt, 'X');
                    } else {
                        push_distinct(&mut pri, 'X');
                        push_distinct(&mut alt, 'K');
                    }
                    has_alt = true;
                    i += 2;
                } else if next == Some(b'k') {
                    push_both(&mut pri, &mut alt, 'K');
                    i += 2;
                } else if matches!(next, Some(b'e' | b'i' | b'y')) {
                    if matches!(next, Some(b'i')) && next2.is_some_and(is_vowel) {
                        push_both(&mut pri, &mut alt, 'X');
                    } else {
                        push_both(&mut pri, &mut alt, 'S');
                    }
                    i += 1;
                } else {
                    push_both(&mut pri, &mut alt, 'K');
                    i += 1;
                }
            }
            b'd' => {
                if next == Some(b'g') && matches!(next2, Some(b'e' | b'i' | b'y')) {
                    push_both(&mut pri, &mut alt, 'J');
                    i += 2;
                } else {
                    push_both(&mut pri, &mut alt, 'T');
                    i += 1;
                }
            }
            b'f' | b'v' => {
                push_both(&mut pri, &mut alt, 'F');
                i += 1;
            }
            b'g' => {
                if next == Some(b'h') {
                    if i == 0 {
                        push_both(&mut pri, &mut alt, 'K');
                    } else if i + 2 == n && bytes.get(i - 1).copied() == Some(b'u') {
                        push_both(&mut pri, &mut alt, 'F');
                    }
                    i += 2;
                } else if matches!(next, Some(b'e' | b'i' | b'y')) {
                    push_distinct(&mut pri, 'J');
                    push_distinct(&mut alt, 'K');
                    has_alt = true;
                    i += 1;
                } else {
                    push_both(&mut pri, &mut alt, 'K');
                    i += 1;
                }
            }
            b'h' => {
                let prev_vowel = i > 0 && is_vowel(bytes[i - 1]);
                let next_vowel = next.is_some_and(is_vowel);
                if (i == 0 && next_vowel) || (prev_vowel && next_vowel) {
                    push_both(&mut pri, &mut alt, 'H');
                }
                i += 1;
            }
            b'j' => {
                push_both(&mut pri, &mut alt, 'J');
                i += 1;
            }
            b'k' | b'q' => {
                push_both(&mut pri, &mut alt, 'K');
                i += 1;
            }
            b'l' => {
                push_both(&mut pri, &mut alt, 'L');
                i += 1;
            }
            b'm' => {
                push_both(&mut pri, &mut alt, 'M');
                i += 1;
            }
            b'n' => {
                push_both(&mut pri, &mut alt, 'N');
                i += 1;
            }
            b'r' => {
                push_both(&mut pri, &mut alt, 'R');
                i += 1;
            }
            b's' => {
                if next == Some(b'h') {
                    push_both(&mut pri, &mut alt, 'X');
                    i += 2;
                } else {
                    push_both(&mut pri, &mut alt, 'S');
                    i += 1;
                }
            }
            b't' => {
                if next == Some(b'h') {
                    push_distinct(&mut pri, '0');
                    push_distinct(&mut alt, 'T');
                    has_alt = true;
                    i += 2;
                } else if next == Some(b'i') && matches!(next2, Some(b'o' | b'a')) {
                    push_both(&mut pri, &mut alt, 'X');
                    i += 2;
                } else {
                    push_both(&mut pri, &mut alt, 'T');
                    i += 1;
                }
            }
            b'w' => {
                if next.is_some_and(is_vowel) {
                    push_both(&mut pri, &mut alt, 'W');
                }
                i += 1;
            }
            b'x' => {
                if i == 0 {
                    push_both(&mut pri, &mut alt, 'S');
                } else {
                    push_both(&mut pri, &mut alt, 'K');
                    push_both(&mut pri, &mut alt, 'S');
                }
                i += 1;
            }
            b'z' => {
                push_both(&mut pri, &mut alt, 'S');
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    let alt_opt = (has_alt && alt != pri).then_some(alt);
    (pri, alt_opt)
}

#[inline]
fn push_distinct(buf: &mut String, ch: char) {
    if buf.as_bytes().last() != Some(&(ch as u8)) && buf.len() < 8 {
        buf.push(ch);
    }
}

#[inline]
fn is_vowel(b: u8) -> bool {
    matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y')
}

/// Bounded Optimal String Alignment (Damerau-Levenshtein) distance.
///
/// Returns `Some(dist)` if `dist <= max_dist`, otherwise `None` with early exit.
/// Stack-allocated for ASCII words `<= 64` bytes (zero heap allocations).
pub fn damerau_levenshtein_bounded(a: &str, b: &str, max_dist: usize) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    if a.is_ascii() && b.is_ascii() && a.len() <= 64 && b.len() <= 64 {
        return dl_ascii_stack(a.as_bytes(), b.as_bytes(), max_dist);
    }
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    dl_slice(&ac, &bc, max_dist)
}

fn dl_ascii_stack(a: &[u8], b: &[u8], max_dist: usize) -> Option<usize> {
    let m = a.len();
    let n = b.len();
    if m.abs_diff(n) > max_dist {
        return None;
    }
    let cap = (max_dist + 1).min(255) as u8;
    let mut prev2 = [0u8; 65];
    let mut prev = [0u8; 65];
    let mut curr = [0u8; 65];
    for (j, slot) in prev.iter_mut().enumerate().take(n + 1) {
        *slot = (j.min(cap as usize)) as u8;
    }
    for i in 1..=m {
        curr[0] = (i.min(cap as usize)) as u8;
        let mut row_min = curr[0];
        let ai = a[i - 1];
        for j in 1..=n {
            let bj = b[j - 1];
            let cost = u8::from(ai != bj);
            let del = prev[j].saturating_add(1);
            let ins = curr[j - 1].saturating_add(1);
            let sub = prev[j - 1].saturating_add(cost);
            let mut val = del.min(ins).min(sub);
            if i > 1 && j > 1 && ai == b[j - 2] && a[i - 2] == bj {
                val = val.min(prev2[j - 2].saturating_add(1));
            }
            curr[j] = val;
            if val < row_min {
                row_min = val;
            }
        }
        if usize::from(row_min) > max_dist {
            return None;
        }
        prev2[..=n].copy_from_slice(&prev[..=n]);
        prev[..=n].copy_from_slice(&curr[..=n]);
    }
    let ans = usize::from(prev[n]);
    (ans <= max_dist).then_some(ans)
}

fn dl_slice(a: &[char], b: &[char], max_dist: usize) -> Option<usize> {
    let m = a.len();
    let n = b.len();
    if m.abs_diff(n) > max_dist {
        return None;
    }
    let mut prev2 = vec![0usize; n + 1];
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];
    for i in 1..=m {
        curr[0] = i;
        let mut row_min = i;
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut val = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                val = val.min(prev2[j - 2] + 1);
            }
            curr[j] = val;
            row_min = row_min.min(val);
        }
        if row_min > max_dist {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut curr);
    }
    (prev[n] <= max_dist).then_some(prev[n])
}

#[inline]
pub(super) fn phones_match(a: &(String, Option<String>), b: &(String, Option<String>)) -> bool {
    if a.0.is_empty() || b.0.is_empty() {
        return false;
    }
    if a.0 == b.0 {
        return true;
    }
    if let Some(aa) = &a.1 {
        if aa == &b.0 {
            return true;
        }
        if let Some(bb) = &b.1 {
            if aa == bb {
                return true;
            }
        }
    }
    if let Some(bb) = &b.1 {
        if &a.0 == bb {
            return true;
        }
    }
    false
}

#[inline]
pub(super) fn same_initial_sound(a: &str, b: &str) -> bool {
    let (Some(ca), Some(cb)) = (a.as_bytes().first().copied(), b.as_bytes().first().copied()) else {
        return false;
    };
    if ca == cb {
        return true;
    }
    matches!(
        (ca, cb),
        (b'c', b'k')
            | (b'k', b'c')
            | (b'z', b's')
            | (b's', b'z')
            | (b'f', b'p')
            | (b'p', b'f')
            | (b'j', b'g')
            | (b'g', b'j')
    )
}

/// Sorted common everyday English words protected against single-word fuzzy bias
/// hijacking unless explicitly preceded by an app/contact invocation verb.
const COMMON_ENGLISH: &[&str] = &[
    "about", "after", "again", "alacrity", "aloud", "always", "and", "apple", "around", "back",
    "badly", "bank", "bear", "before", "better", "bird", "black", "bread", "brown", "button",
    "buy", "call", "cat", "chair", "check", "chest", "class", "clawed", "close", "code", "coffee",
    "cold", "copy", "couch", "count", "cursor", "daily", "dance", "dark", "direct", "dirt",
    "document", "dog", "door", "down", "drink", "early", "earth", "eight", "email", "emails",
    "enjoy", "everyone", "experience", "fast", "feel", "file", "files", "finder", "first", "five",
    "flew", "folder", "forecast", "four", "fox", "friendly", "from", "garden", "ghost", "golden",
    "good", "green", "hand", "hands", "have", "hello", "here", "home", "hot", "house", "inbox",
    "into", "jumps", "kind", "king", "lane", "lazy", "leather", "leave", "left", "letter",
    "letters", "lights", "like", "linear", "lion", "list", "lower", "mail", "make", "meeting",
    "memory", "message", "messages", "milk", "mode", "morning", "motion", "movie", "music", "name",
    "next", "notes", "notion", "open", "order", "other", "over", "paced", "page", "pain", "paper",
    "parakeet", "phone", "plane", "play", "please", "press", "quick", "quiet", "read", "real",
    "right", "room", "safari", "schedule", "screen", "search", "send", "seven", "should", "slack",
    "smoothly", "sofa", "sound", "speak", "start", "store", "story", "street", "stroll", "sunset",
    "switch", "table", "take", "talk", "tap", "tea", "terminal", "text", "that", "their", "them",
    "then", "there", "they", "this", "three", "throne", "through", "tiger", "time", "today",
    "tomorrow", "turn", "under", "until", "valuable", "voice", "wait", "walk", "wall", "warp",
    "water", "weather", "weekends", "went", "what", "when", "where", "whisper", "window", "winter",
    "with", "work", "write", "yesterday", "your", "zen", "zoom",
];

#[inline]
pub(super) fn is_common_english(word_lower: &str) -> bool {
    COMMON_ENGLISH.binary_search(&word_lower).is_ok()
}
