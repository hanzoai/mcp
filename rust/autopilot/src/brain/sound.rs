//! What a name sounds like, so one said in another language's letters, or heard
//! a letter wrong, still finds it.

/// Korean names of the Latin letters and of the digits, longest first.
const SPELLED: &[(&str, char)] = &[
    ("더블유", 'w'),
    ("에이치", 'h'),
    ("에스", 's'),
    ("에프", 'f'),
    ("에이", 'a'),
    ("아이", 'i'),
    ("제이", 'j'),
    ("케이", 'k'),
    ("브이", 'v'),
    ("엑스", 'x'),
    ("와이", 'y'),
    ("쓰리", '3'),
    ("포", '4'),
    ("투", '2'),
    ("원", '1'),
    ("비", 'b'),
    ("씨", 'c'),
    ("디", 'd'),
    ("이", 'e'),
    ("지", 'g'),
    ("엘", 'l'),
    ("엠", 'm'),
    ("엔", 'n'),
    ("오", 'o'),
    ("피", 'p'),
    ("큐", 'q'),
    ("알", 'r'),
    ("티", 't'),
    ("유", 'u'),
    ("제트", 'z'),
];

/// A word said letter by letter, "에프엘", as the letters.
pub(super) fn spelled(word: &str) -> Option<String> {
    let mut rest = word;
    let (mut out, mut count) = (String::new(), 0);
    while !rest.is_empty() {
        if let Some(c) = rest.chars().next().filter(char::is_ascii_alphanumeric) {
            out.push(c.to_ascii_lowercase());
            rest = &rest[1..];
        } else {
            let (said, c) = SPELLED.iter().find(|(said, _)| rest.starts_with(said))?;
            out.push(*c);
            rest = &rest[said.len()..];
        }
        count += 1;
    }
    // One syllable alone is a word of its own.
    (count >= 2 && !word.is_ascii()).then_some(out)
}

/// The consonants of a text by the class they are heard as, with a mark for a
/// vowel it starts with. Latin letters and Hangul come to the same classes.
pub(super) fn of(text: &str) -> String {
    let mut out = String::new();
    let mut push = |c: char, out: &mut String| {
        if !out.ends_with(c) {
            out.push(c);
        }
    };
    let letters: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    for (at, &c) in letters.iter().enumerate() {
        let next = letters.get(at + 1).copied();
        match c {
            '가'..='힣' => {
                let syllable = c as u32 - 0xac00;
                let initial = [
                    "k", "k", "n", "t", "t", "l", "m", "p", "p", "s", "s", "", "s", "s", "s", "k",
                    "t", "p", "h",
                ][(syllable / 588) as usize];
                let last = [
                    "", "k", "k", "k", "n", "n", "n", "t", "l", "k", "m", "p", "l", "l", "p", "l",
                    "m", "p", "p", "t", "t", "n", "t", "t", "k", "t", "p", "t",
                ][(syllable % 28) as usize];
                if initial.is_empty() && out.is_empty() {
                    out.push('*');
                }
                for c in initial.chars().chain(last.chars()) {
                    push(c, &mut out);
                }
            }
            'a' | 'e' | 'i' | 'o' | 'u' => {
                if out.is_empty() {
                    out.push('*');
                }
            }
            'c' if matches!(next, Some('e' | 'i' | 'y')) => push('s', &mut out),
            'c' | 'g' | 'k' | 'q' => push('k', &mut out),
            'x' => {
                push('k', &mut out);
                push('s', &mut out);
            }
            'b' | 'f' | 'p' | 'v' => push('p', &mut out),
            'd' | 't' => push('t', &mut out),
            // An "r" closing a syllable is silent as Korean writes it.
            'r' if !matches!(next, Some('a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'r')) => {}
            'l' | 'r' => push('l', &mut out),
            'j' | 's' | 'z' => push('s', &mut out),
            'm' | 'n' => push(c, &mut out),
            '0'..='9' => out.push(c),
            _ => {}
        }
    }
    out
}

/// Whether every word said sounds as the word of the name in its place.
pub(super) fn alike(said: &str, name: &str) -> bool {
    // Only Hangul and Latin are read here.
    let readable = |c: char| c.is_ascii() || ('가'..='힣').contains(&c);
    if !said.chars().all(readable) {
        return false;
    }
    let said: Vec<String> = said
        .split(' ')
        .map(|w| spelled(w).unwrap_or_else(|| w.to_string()))
        .collect();
    let whole = of(&said.concat());
    // Two consonants are too few to tell words apart.
    if whole.chars().count() < 3 {
        return false;
    }
    if whole == of(&name.replace(' ', "")) {
        return true;
    }
    let held: Vec<&str> = name.split([' ', '-']).collect();
    said.len() <= held.len()
        && said
            .iter()
            .zip(held)
            .all(|(s, h)| s == h || !s.is_ascii() && of(s).len() >= 2 && of(s) == of(h))
}
