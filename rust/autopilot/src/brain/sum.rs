//! A sum, pressed on a keypad's own buttons.

use super::find::usable;
use super::lang;
use crate::{Element, Role};

const SIGNS: &[(&str, &str)] = &[
    ("w.equals", "="),
    ("w.plus", "+"),
    ("w.minus", "-"),
    ("w.times", "*"),
    ("w.over", "/"),
];

/// The keys said one after another: "7 plus 8 equals", "7, 8, 9". Only what
/// was said is pressed.
pub(super) fn sequence(text: &str) -> Option<Vec<String>> {
    let mut keys = Vec::new();
    for word in spaced(&text.replace([',', '，', '、'], " "), None).split_whitespace() {
        if matches!(word, "+" | "-" | "*" | "/" | "=") {
            keys.push(word.to_string());
        } else {
            keys.extend(digits(word)?.chars().map(String::from));
        }
    }
    (2..=20).contains(&keys.len()).then_some(keys)
}

fn digits(word: &str) -> Option<String> {
    if word.len() <= 12 && word.chars().all(|c| c.is_ascii_digit() || c == '.') {
        Some(word.to_string())
    } else {
        lang::number(word).map(|n| n.to_string())
    }
}

/// The text with its signs written as signs, each on its own.
fn spaced(text: &str, joiner: Option<&str>) -> String {
    let mut spaced = format!(" {} ", lang::folded(text));
    for c in ['+', '*', '/', '-', '×', '÷', '−', '='] {
        spaced = spaced.replace(c, &format!(" {c} "));
    }
    spaced = spaced.replace('×', "*").replace('÷', "/").replace('−', "-");
    // Words first, the long phrases before the words inside them.
    let mut signs: Vec<(&str, &str)> = SIGNS
        .iter()
        .flat_map(|(key, sign)| lang::all(key).map(move |w| (w, *sign)))
        .collect();
    signs.extend(
        joiner
            .iter()
            .flat_map(|j| lang::all("w.join").map(|w| (w, *j))),
    );
    signs.sort_by_key(|(w, _)| std::cmp::Reverse(w.len()));
    for (word, sign) in signs {
        // An unspaced script writes them against the numbers.
        let apart = word
            .chars()
            .all(|c| !('\u{4e00}'..='\u{9fff}').contains(&c));
        let (from, to) = if apart {
            (format!(" {word} "), format!(" {sign} "))
        } else {
            (word.to_string(), format!(" {sign} "))
        };
        spaced = spaced.replace(&from, &to);
    }
    spaced
}

/// The keys of a sum, in order, ending in `=`. `joiner` is what "and" means
/// after "add" or "multiply".
pub(super) fn sum(text: &str, joiner: Option<&str>) -> Option<Vec<String>> {
    let spaced = spaced(text.trim_end_matches(['?', '.', '=', '？', '。']), joiner);
    let mut keys = Vec::new();
    let mut numbers = 0;
    let mut operator = false;
    for word in spaced.split_whitespace() {
        if matches!(word, "+" | "-" | "*" | "/") {
            if numbers == 0 || operator {
                return None;
            }
            keys.push(word.to_string());
            operator = true;
            continue;
        }
        let digits = digits(word)?;
        if numbers > 0 && !operator {
            return None;
        }
        keys.extend(digits.chars().map(String::from));
        numbers += 1;
        operator = false;
    }
    // At most nineteen keys and the equals sign, within a request's acts.
    if numbers < 2 || operator || keys.len() > 19 {
        return None;
    }
    keys.push("=".into());
    Some(keys)
}

/// The one control for a keypad key.
pub(super) fn pad<'a>(key: &str, elements: &'a [Element]) -> Option<&'a Element> {
    let named = |name: &str| -> bool {
        if name == key {
            return true;
        }
        if key.chars().all(|c| c.is_ascii_digit()) {
            return lang::number(name) == key.parse().ok();
        }
        let list = match key {
            "+" => "w.plus",
            "-" => "w.minus",
            "*" => "w.times",
            "/" => "w.over",
            "=" => "w.equals",
            "." => "w.point",
            _ => return false,
        };
        lang::is(list, name)
            || matches!(
                (key, name),
                ("+", "add")
                    | ("-", "−" | "subtract")
                    | ("*", "×" | "multiply")
                    | ("/", "÷" | "divide")
            )
    };
    let found: Vec<&Element> = elements
        .iter()
        .filter(usable)
        .filter(|e| named(lang::folded(e.name.trim()).as_str()))
        .collect();
    // A button and the label drawn on it are one key.
    let drawn = found.iter().any(|e| e.role != Role::Text);
    let mut hits = found.into_iter().filter(|e| !drawn || e.role != Role::Text);
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}
