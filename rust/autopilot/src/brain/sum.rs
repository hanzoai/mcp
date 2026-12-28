//! A sum, pressed on a keypad's own buttons.

use super::rules::usable;
use crate::Element;

/// The keys of a sum, in order, ending in `=`.
pub(super) fn sum(part: &str) -> Option<Vec<String>> {
    let lower = part
        .replace("divided by", " / ")
        .replace("multiplied by", " * ");
    let (verb, rest) = [
        "add ",
        "multiply ",
        "calculate ",
        "compute ",
        "what is ",
        "what's ",
    ]
    .iter()
    .find_map(|v| lower.strip_prefix(v).map(|r| (*v, r)))
    .unwrap_or(("", &lower));
    let joiner = match verb {
        "add " => Some("+"),
        "multiply " => Some("*"),
        _ => None,
    };
    let mut keys = Vec::new();
    let mut numbers = 0;
    let mut operator = false;
    let spaced: String = rest
        .trim()
        .trim_end_matches(['?', '.', '='])
        .chars()
        .map(|c| {
            if "+-*/×÷".contains(c) {
                format!(" {c} ")
            } else {
                c.to_string()
            }
        })
        .collect();
    for word in spaced.split_whitespace() {
        let sign = match word {
            "plus" | "+" => Some("+"),
            "minus" | "-" => Some("-"),
            "times" | "x" | "*" | "×" => Some("*"),
            "over" | "/" | "÷" => Some("/"),
            "and" | "by" | "to" => joiner,
            _ => None,
        };
        match sign {
            Some(s) if numbers > 0 && !operator => {
                keys.push(s.to_string());
                operator = true;
            }
            Some(_) => return None,
            None => {
                if word.len() > 12
                    || !word.chars().all(|c| c.is_ascii_digit() || c == '.')
                    || (numbers > 0 && !operator)
                {
                    return None;
                }
                keys.extend(word.chars().map(String::from));
                numbers += 1;
                operator = false;
            }
        }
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
    const WORDS: &[(&str, &str)] = &[
        ("+", "plus add"),
        ("-", "− minus subtract"),
        ("*", "× multiply times"),
        ("/", "÷ divide"),
        ("=", "equals"),
        (".", "point decimal"),
        ("0", "zero"),
        ("1", "one"),
        ("2", "two"),
        ("3", "three"),
        ("4", "four"),
        ("5", "five"),
        ("6", "six"),
        ("7", "seven"),
        ("8", "eight"),
        ("9", "nine"),
    ];
    let other = WORDS.iter().find(|(k, _)| *k == key)?.1;
    let mut hits = elements.iter().filter(usable).filter(|e| {
        let name = e.name.trim().to_lowercase();
        name == key || other.split(' ').any(|w| w == name)
    });
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}
