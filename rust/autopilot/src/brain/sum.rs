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

/// Numbers said in words, written in digits: "a hundred and five" is 105.
/// "and" belongs to a number only after its hundreds or thousands.
fn spelled(text: &str) -> String {
    let words: Vec<String> = lang::folded(text)
        .split_whitespace()
        .flat_map(|w| {
            let parts: Vec<&str> = w.split('-').collect();
            let numbers = parts.len() == 2 && parts.iter().all(|p| value(p).is_some());
            if numbers {
                parts.iter().map(|p| p.to_string()).collect()
            } else {
                vec![w.to_string()]
            }
        })
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let (mut total, mut group, mut at) = (0u64, None::<u64>, i);
        while at < words.len() {
            let word = words[at].as_str();
            let next = words.get(at + 1).map(String::as_str);
            if lang::is("w.hundred", word) && group.is_none_or(|g| g < 100) {
                group = Some(group.unwrap_or(1) * 100);
            } else if lang::is("w.thousand", word) && total == 0 {
                total = group.take().unwrap_or(1) * 1000;
            } else if (word == "a" || word == "an")
                && group.is_none()
                && next.is_some_and(|n| lang::is("w.hundred", n) || lang::is("w.thousand", n))
            {
                group = Some(1);
            } else if word == "and"
                && at > i
                && group.map_or(total > 0, |g| g % 100 == 0)
                && next.is_some_and(|n| value(n).is_some())
            {
            } else if let Some(v) = value(word) {
                match group {
                    None => group = Some(v),
                    Some(g) if g % 100 == 0 && v < 100 => group = Some(g + v),
                    Some(g) if g % 10 == 0 && g % 100 >= 20 && v < 10 => group = Some(g + v),
                    Some(_) => break,
                }
            } else {
                break;
            }
            at += 1;
        }
        if at > i && (total > 0 || group.is_some()) {
            out.push((total + group.unwrap_or(0)).to_string());
            i = at;
        } else {
            out.push(words[i].clone());
            i += 1;
        }
    }
    out.join(" ")
}

/// A number word below a hundred.
fn value(word: &str) -> Option<u64> {
    if let Some(at) = lang::all("w.tens").position(|w| w == word) {
        // Every language lists the same eight, in order.
        return Some((at as u64 % 8) * 10 + 20);
    }
    if word.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    lang::number(word).and_then(|n| u64::try_from(n).ok())
}

/// The keys of a sum, in order, ending in `=`. `joiner` is what "and" means
/// after "add" or "multiply".
pub(super) fn sum(text: &str, joiner: Option<&str>) -> Option<Vec<String>> {
    keyed(text, joiner).or_else(|| {
        // "add one hundred and five": with one number there is nothing to add,
        // so the last "and" parts two of them.
        let joiner = joiner?;
        lang::all("w.join").find_map(|word| {
            let (a, b) = text.rsplit_once(&format!(" {word} "))?;
            // "add hundred and four" names one number, not two.
            if bare_scale(a) {
                return None;
            }
            keyed(
                &format!("{} {joiner} {}", spelled(a), spelled(b)),
                Some(joiner),
            )
        })
    })
}

/// Whether the text ends in "hundred" or "thousand" with no count of them.
fn bare_scale(text: &str) -> bool {
    let folded = lang::folded(text);
    let mut words = folded.split_whitespace().rev();
    let scale = words
        .next()
        .is_some_and(|w| lang::is("w.hundred", w) || lang::is("w.thousand", w));
    scale && !words.next().is_some_and(|w| w == "a" || value(w).is_some())
}

/// What a sum comes to, for where there is no keypad to press it on.
pub(super) fn worth(text: &str) -> Option<String> {
    let keys = keyed(text, None)?.concat();
    let mut total = 0.0;
    // What is added last: a product still being multiplied out.
    let (mut term, mut sign) = (0.0, '+');
    for (at, _) in keys.match_indices(['+', '-', '*', '/', '=']) {
        let number: f64 = keys[..at]
            .rsplit(['+', '-', '*', '/'])
            .next()?
            .parse()
            .ok()?;
        match sign {
            '*' => term *= number,
            '/' => term /= number,
            _ => {
                total += term;
                term = if sign == '-' { -number } else { number };
            }
        }
        sign = keys[at..].chars().next()?;
    }
    let sum = ((total + term) * 1e9).round() / 1e9;
    sum.is_finite().then(|| sum.to_string())
}

fn keyed(text: &str, joiner: Option<&str>) -> Option<Vec<String>> {
    let text = spelled(text.trim_end_matches(['?', '.', '=', '？', '。']));
    let spaced = spaced(&text, joiner);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::desk::control;

    fn spelt(keys: Option<Vec<String>>) -> Option<String> {
        keys.map(|k| k.join(" "))
    }

    #[test]
    fn a_sum_is_keyed_as_it_was_said() {
        for (said, joiner, keys) in [
            ("12 times 4?", None, "1 2 * 4 ="),
            ("a hundred and five plus two", None, "1 0 5 + 2 ="),
            ("twenty-one times two", None, "2 1 * 2 ="),
            ("one thousand two hundred plus 1", None, "1 2 0 0 + 1 ="),
            ("2 and 3", Some("+"), "2 + 3 ="),
            ("one hundred and five", Some("+"), "1 0 0 + 5 ="),
            (
                "123456789 + 123456789",
                None,
                "1 2 3 4 5 6 7 8 9 + 1 2 3 4 5 6 7 8 9 =",
            ),
        ] {
            assert_eq!(spelt(sum(said, joiner)).as_deref(), Some(keys), "{said}");
        }
    }

    #[test]
    fn what_is_not_a_whole_sum_presses_nothing() {
        for (said, joiner) in [
            ("7", None),
            ("7 plus", None),
            ("plus 7 2", None),
            ("7 plus plus 2", None),
            ("7 2", None),
            ("2 and 3", None),
            ("hundred and four", Some("+")),
            ("1234567890 + 123456789", None),
        ] {
            assert_eq!(sum(said, joiner), None, "{said}");
        }
        assert_eq!(spelt(sequence("7, 8, 9")).as_deref(), Some("7 8 9"));
        assert_eq!(sequence("7"), None);
        assert_eq!(sequence("7 frogs"), None);
    }

    #[test]
    fn a_key_is_the_one_control_of_that_name() {
        let keypad = [
            control(1, Role::Button, "7"),
            control(2, Role::Text, "7"),
            control(3, Role::Button, "×"),
            control(4, Role::Button, "Equals"),
            control(5, Role::Button, "eight"),
            control(6, Role::Button, "9"),
            control(7, Role::Button, "9"),
        ];
        let id = |key| pad(key, &keypad).map(|e| e.id);
        assert_eq!(id("7"), Some(1));
        assert_eq!(id("*"), Some(3));
        assert_eq!(id("="), Some(4));
        assert_eq!(id("8"), Some(5));
        assert_eq!(id("9"), None, "two of them");
        assert_eq!(id("+"), None);
    }
}
