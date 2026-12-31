//! What is known of a window beyond its controls, the same on every system.
//! No platform calls.

#![cfg_attr(not(any(target_os = "linux", target_os = "macos", target_os = "windows")), allow(dead_code))]

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A reload button that has had another name for this long has that name at rest.
const SETTLED: Duration = Duration::from_secs(30);

/// How each window's reload button reads at rest. While a page is fetched the
/// button stops it, and says so in its name or its tooltip.
#[derive(Default)]
pub struct Reload {
    seen: HashMap<u64, (String, Option<Instant>)>,
}

impl Reload {
    /// Whether the button of `window`, reading `name` now, says a page is loading.
    pub fn loading(&mut self, window: u64, name: &str, now: Instant) -> bool {
        // In English it says so itself; in any language it reads unlike at rest.
        if name.lines().any(|line| line.trim_start().to_lowercase().starts_with("stop")) {
            return true;
        }
        let Some((rest, since)) = self.seen.get_mut(&window) else {
            if !name.trim().is_empty() {
                self.seen.insert(window, (name.to_string(), None));
            }
            return false;
        };
        if rest == name {
            *since = None;
            return false;
        }
        if now.duration_since(*since.get_or_insert(now)) < SETTLED {
            return true;
        }
        (*rest, *since) = (name.to_string(), None);
        false
    }
}

/// Whether a scroll bar standing at `at` between `low` and `high` has more
/// above, and more below.
pub fn more(at: f64, low: f64, high: f64) -> (bool, bool) {
    let slack = (high - low) * 0.005;
    if slack <= 0.0 {
        return (false, false);
    }
    (at > low + slack, at < high - slack)
}

/// Where to put the pointer back after a scroll at `at` moved it from `was`:
/// nowhere when it was there already, or the person has moved it since.
pub fn home(was: (i32, i32), at: (i32, i32), now: (i32, i32)) -> Option<(i32, i32)> {
    let near = |a: (i32, i32), b: (i32, i32)| (a.0 - b.0).abs() <= 2 && (a.1 - b.1).abs() <= 2;
    (!near(was, at) && near(now, at)).then_some(was)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reload_button_that_reads_otherwise_is_loading() {
        let (mut reload, start) = (Reload::default(), Instant::now());
        assert!(!reload.loading(1, "Recargar\nCargar de nuevo", start));
        assert!(reload.loading(1, "Recargar\nDetener", start));
        assert!(!reload.loading(1, "Recargar\nCargar de nuevo", start));
        assert!(reload.loading(2, "Reload\nStop loading this page", start));
        // Another window's button has its own rest.
        assert!(!reload.loading(2, "Reload", start));
    }

    #[test]
    fn a_name_that_stays_becomes_the_one_at_rest() {
        let (mut reload, start) = (Reload::default(), Instant::now());
        assert!(!reload.loading(1, "Detener", start));
        assert!(reload.loading(1, "Recargar", start));
        assert!(!reload.loading(1, "Recargar", start + SETTLED));
        assert!(!reload.loading(1, "Recargar", start + SETTLED));
    }

    #[test]
    fn a_bar_says_which_way_there_is_more() {
        assert_eq!(more(0.0, 0.0, 1.0), (false, true));
        assert_eq!(more(0.5, 0.0, 1.0), (true, true));
        assert_eq!(more(900.0, 0.0, 900.0), (true, false));
        assert_eq!(more(0.0, 0.0, 0.0), (false, false));
    }

    #[test]
    fn the_pointer_goes_back_unless_the_person_moved_it() {
        assert_eq!(home((5, 5), (100, 100), (100, 101)), Some((5, 5)));
        assert_eq!(home((5, 5), (100, 100), (400, 100)), None);
        assert_eq!(home((100, 100), (100, 100), (100, 100)), None);
    }
}
