//! The size a window is asked to have: "half as wide", "800 by 600", "a bit
//! smaller", "a third of the screen". Every word must be known, or the words
//! are about something else.

use super::lang;
use crate::Rect;

/// Which of a window's sides the words are about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Both,
    Wide,
    Tall,
}

/// What a request says before its size: "narrow the window" is smaller and wide.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ask {
    /// Smaller is below zero, bigger above it, and neither is zero.
    pub way: i32,
    pub side: Side,
}

const PARTS: [(&str, f64); 3] = [
    ("w.size_half", 0.5),
    ("w.size_third", 1.0 / 3.0),
    ("w.size_quarter", 0.25),
];
const TIMES: [(&str, f64); 2] = [("w.size_double", 2.0), ("w.size_triple", 3.0)];
const OTHER: [&str; 11] = [
    "w.size_smaller",
    "w.size_bigger",
    "w.size_wide",
    "w.size_tall",
    "w.size_slightly",
    "w.size_much",
    "w.size_percent",
    "w.size_by",
    "w.size_whole",
    "w.size_to",
    "w.size_around",
];
/// The least a window is asked to be.
const LEAST: i32 = 120;

/// The numbers said and the lists the other words are in.
fn read(said: &str, tongue: usize) -> Option<(Vec<f64>, Vec<&'static str>)> {
    let keys = || {
        PARTS
            .iter()
            .chain(&TIMES)
            .map(|(key, _)| *key)
            .chain(OTHER)
    };
    let text = lang::plain(said);
    let mut left = text.trim_start();
    let (mut numbers, mut found) = (Vec::new(), Vec::new());
    while !left.is_empty() {
        let digits = left
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(left.len());
        if digits > 0 {
            numbers.push(left[..digits].parse().ok()?);
            left = left[digits..].trim_start();
            continue;
        }
        // A word ends at a space or a number, but where words are not spaced.
        let ends = |word: &str| {
            !word.chars().next_back().is_some_and(char::is_alphabetic)
                || word.chars().any(lang::wide)
                || !left[word.len()..].starts_with(char::is_alphabetic)
        };
        let longest = keys()
            .flat_map(|key| lang::list(tongue, key))
            .filter(|w| left.starts_with(w.as_str()) && ends(w))
            .map(|w| w.len())
            .max();
        if let Some(length) = longest {
            let word = &left[..length];
            found.extend(keys().filter(|key| lang::list(tongue, key).iter().any(|w| w == word)));
            left = left[length..].trim_start_matches([' ', ',']);
            continue;
        }
        let end = left.find(' ').unwrap_or(left.len());
        numbers.push(f64::from(lang::number(&left[..end])?));
        left = left[end..].trim_start();
    }
    Some((numbers, found))
}

/// Where a window at `now` goes to have the size asked for, on a desktop of
/// `desk`. `None` when the words do not say a size.
pub(super) fn sized(
    said: &str,
    tongue: usize,
    ask: Ask,
    now: Rect,
    desk: (i32, i32),
) -> Option<Rect> {
    let (numbers, found) = read(said, tongue)?;
    let has = |key: &str| found.contains(&key);
    let one = |rows: &[(&str, f64)]| -> Option<Option<f64>> {
        let mut said = rows.iter().filter(|(key, _)| has(key)).map(|(_, n)| *n);
        let first = said.next();
        said.next().is_none().then_some(first)
    };
    let (part, times) = (one(&PARTS)?, one(&TIMES)?);
    let side = match (has("w.size_wide"), has("w.size_tall")) {
        (true, false) => Side::Wide,
        (false, true) => Side::Tall,
        (false, false) => ask.side,
        (true, true) => Side::Both,
    };
    let way = if has("w.size_smaller") {
        -1
    } else if has("w.size_bigger") {
        1
    } else {
        ask.way
    };
    let whole = has("w.size_whole");
    let base = if whole {
        desk
    } else {
        (now.w, now.h)
    };
    let scaled = |by: f64| {
        let side_of = |length: i32| (f64::from(length) * by).round() as i32;
        match side {
            Side::Both => (side_of(base.0), side_of(base.1)),
            Side::Wide => (side_of(base.0), now.h),
            Side::Tall => (now.w, side_of(base.1)),
        }
    };
    // "A third smaller" leaves two thirds; "to a third" leaves one.
    let changed = |share: f64| {
        if way == 0 || whole || has("w.size_to") {
            share
        } else {
            1.0 + f64::from(way) * share
        }
    };
    let grown = |n: f64| if way < 0 { 1.0 / n } else { n };
    let (w, h) = match (numbers.as_slice(), part, times) {
        ([w, h], None, None) if has("w.size_by") => (*w as i32, *h as i32),
        ([n], None, None) if has("w.size_percent") => scaled(changed(n / 100.0)),
        ([n], Some(part), None) => scaled(changed(n * part)),
        ([n], None, None) if (1.0..=10.0).contains(n) => scaled(grown(*n)),
        ([n], None, None) if *n >= 100.0 => match side {
            Side::Wide => (*n as i32, now.h),
            Side::Tall => (now.w, *n as i32),
            Side::Both => return None,
        },
        ([], Some(part), None) => scaled(changed(part)),
        ([], None, Some(times)) => scaled(grown(times)),
        ([], None, None) if whole && way == 0 => scaled(1.0),
        ([], None, None) => {
            let (little, lot) = (has("w.size_slightly"), has("w.size_much"));
            // "A bit wide" is a bit wider.
            let way = match way {
                0 if (little || lot) && side != Side::Both => 1,
                way => way,
            };
            scaled(match (way, little, lot) {
                (0, ..) => return None,
                (1.., true, _) => 1.1,
                (1.., _, true) => 1.6,
                (1.., ..) => 1.25,
                (_, true, _) => 0.9,
                (_, _, true) => 0.6,
                _ => 0.8,
            })
        }
        _ => return None,
    };
    let (w, h) = (w.min(desk.0).max(LEAST), h.min(desk.1).max(LEAST));
    // One that was wholly on the desktop stays so.
    let kept = |at: i32, was: i32, length: i32, end: i32| {
        if at >= 0 && at + was <= end {
            at.min(end - length).max(0)
        } else {
            at
        }
    };
    Some(Rect {
        x: kept(now.x, now.w, w, desk.0),
        y: kept(now.y, now.h, h, desk.1),
        w,
        h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Rect = Rect {
        x: 100,
        y: 50,
        w: 1000,
        h: 600,
    };
    const PLAIN: Ask = Ask {
        way: 0,
        side: Side::Both,
    };

    fn got(said: &str, code: &str, ask: Ask) -> Option<(i32, i32)> {
        let tongue = lang::codes().iter().position(|c| *c == code).unwrap();
        sized(said, tongue, ask, NOW, (1920, 1080)).map(|r| (r.w, r.h))
    }

    #[test]
    fn a_size_is_read_from_its_words() {
        for (said, size) in [
            ("about half as wide", (500, 600)),
            ("half the size", (500, 300)),
            ("half as big", (500, 300)),
            ("twice as tall", (1000, 1080)),
            ("50% smaller", (500, 300)),
            ("50 percent smaller", (500, 300)),
            ("20% bigger", (1200, 720)),
            ("a third smaller", (667, 400)),
            ("two thirds of its size", (667, 400)),
            ("800 by 600", (800, 600)),
            ("800x600", (800, 600)),
            ("800 × 600 pixels", (800, 600)),
            ("800 pixels wide", (800, 600)),
            ("300 tall", (1000, 300)),
            ("a bit wider", (1100, 600)),
            ("much narrower", (600, 600)),
            ("smaller", (800, 480)),
            ("a little shorter", (1000, 540)),
            ("half the size of the screen", (960, 540)),
            ("half the width of the screen", (960, 600)),
            ("the size of the screen", (1920, 1080)),
            ("three times wider", (1920, 600)),
            ("twice as small", (500, 300)),
        ] {
            assert_eq!(got(said, "en", PLAIN), Some(size), "{said}");
        }
    }

    #[test]
    fn a_size_is_read_in_every_language() {
        for (code, said, size) in [
            ("zh", "一半大小", (500, 300)),
            ("zh", "原来的一半", (500, 300)),
            ("zh", "小一点", (900, 540)),
            ("zh", "宽一点", (1100, 600)),
            ("zh", "800x600", (800, 600)),
            ("zh", "屏幕的一半", (960, 540)),
            ("fr", "deux fois plus large", (1920, 600)),
            ("fr", "un peu plus petite", (900, 540)),
            ("fr", "à la moitié de sa largeur", (500, 600)),
            ("fr", "à 800 par 600", (800, 600)),
            ("ko", "절반 크기", (500, 300)),
            ("ko", "조금 크게", (1100, 660)),
            ("pl", "dwa razy szersze", (1920, 600)),
            ("pl", "trochę mniejsze", (900, 540)),
            ("pl", "800 na 600", (800, 600)),
            ("es", "un poco más ancha", (1100, 600)),
            ("es", "la mitad de ancha", (500, 600)),
            ("es", "a 800 por 600", (800, 600)),
        ] {
            assert_eq!(got(said, code, PLAIN), Some(size), "{code} {said}");
        }
    }

    #[test]
    fn a_verb_says_which_way_and_by_how_much() {
        let narrow = Ask {
            way: -1,
            side: Side::Wide,
        };
        let shrink = Ask {
            way: -1,
            side: Side::Both,
        };
        let grow = Ask {
            way: 1,
            side: Side::Both,
        };
        assert_eq!(got("", "en", narrow), Some((800, 600)));
        assert_eq!(got("a bit", "en", narrow), Some((900, 600)));
        assert_eq!(got("by a quarter", "en", shrink), Some((750, 450)));
        assert_eq!(got("to a quarter", "en", shrink), Some((250, 150)));
        assert_eq!(got("by half", "en", grow), Some((1500, 900)));
        assert_eq!(got("to 640 by 480", "en", shrink), Some((640, 480)));
    }

    #[test]
    fn words_that_are_not_a_size_are_left() {
        for said in [
            "",
            "always on top",
            "darker",
            "half as wide and twice as tall",
            "title to 2",
            "20",
            "the left half",
            "800 by 600 by 400",
        ] {
            assert_eq!(got(said, "en", PLAIN), None, "{said}");
        }
    }

    #[test]
    fn a_window_stays_on_the_desktop() {
        let near = Rect { x: 900, ..NOW };
        let wider = Ask {
            way: 1,
            side: Side::Wide,
        };
        assert_eq!(
            sized("", 0, wider, near, (1920, 1080)),
            Some(Rect {
                x: 670,
                w: 1250,
                ..near
            })
        );
        // One on the display beside it is not brought over.
        let beside = Rect { x: 2000, ..NOW };
        assert_eq!(
            sized("smaller", 0, PLAIN, beside, (1920, 1080)).map(|r| r.x),
            Some(2000)
        );
    }
}
