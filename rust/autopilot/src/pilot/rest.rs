//! An agent stopped at a usage limit: its menu is answered with the option that
//! waits, and once the limit lifts it is told to go on, if nothing has happened
//! there since.

use super::manage::reply;
use super::run::Core;
use crate::guard::{self, Choice};
use crate::{Act, Limit, Mode, Source, State, Terminal};
use std::time::{Duration, Instant};

const GO: &str = "continue";

/// One terminal waiting out a limit.
pub(super) struct Rest {
    /// Unix seconds the limit lifts.
    until: u64,
    left: Left,
}

enum Left {
    /// Not yet come to rest.
    Moving,
    /// At rest, showing this.
    At(String),
    /// Told to go on, or someone else was there first.
    Over,
}

impl Rest {
    pub(super) fn end(&mut self) {
        self.left = Left::Over;
    }
}

fn resting(t: &Terminal) -> bool {
    t.question.is_none() && !matches!(t.state, State::Working | State::Asking)
}

impl Core {
    /// Takes up each new limit, and follows what its terminal shows.
    pub(super) fn note_limits(&mut self, terminals: &[Terminal]) {
        let now = self.parts.watch.now();
        for t in terminals.iter().filter(|t| t.agent && !t.own) {
            let Some(until) = t.limit.and_then(|l| l.until).filter(|u| *u > now) else {
                continue;
            };
            if self.rests.get(&t.element).is_none_or(|r| r.until != until) {
                let left = Left::Moving;
                self.rests.insert(t.element, Rest { until, left });
            }
        }
        self.rests.retain(|element, rest| {
            let Some(t) = terminals.iter().find(|t| t.element == *element) else {
                return false;
            };
            match &rest.left {
                Left::Moving if resting(t) => rest.left = Left::At(t.tail.clone()),
                Left::At(tail) if !resting(t) || *tail != t.tail => rest.end(),
                _ => {}
            }
            true
        });
    }

    /// `or`, or the moment the next limit lifts if that comes sooner.
    pub(super) fn lifts(&self, or: Instant) -> Instant {
        let now = self.parts.watch.now();
        self.rests
            .values()
            .filter(|r| !matches!(r.left, Left::Over) && r.until > now)
            .filter_map(|r| Instant::now().checked_add(Duration::from_secs(r.until - now)))
            .fold(or, Instant::min)
    }

    /// Tells each agent whose limit has lifted to go on, once, after looking
    /// again. While the person is at the computer it waits.
    pub(super) fn resume_limits(&mut self) {
        let now = self.parts.watch.now();
        let lifted = |r: &Rest| matches!(r.left, Left::At(_)) && r.until <= now;
        if self.mode() != Mode::Autopilot || !self.rests.values().any(lifted) {
            return;
        }
        if !self
            .parts
            .native
            .idle()
            .is_ok_and(|idle| idle >= self.pace.quiet)
        {
            return;
        }
        let Ok(terminals) = self.scan() else {
            return;
        };
        self.note_limits(&terminals);
        for mut t in terminals {
            let due = self.rests.get(&t.element).is_some_and(lifted);
            if !due || t.tty.is_none() || self.claimed(t.element) {
                continue;
            }
            let Some(rest) = self.rests.get_mut(&t.element) else {
                continue;
            };
            rest.end();
            // The screen may no longer say so; this is still the same stop.
            t.limit = Some(Limit {
                until: Some(rest.until),
            });
            let acts = vec![
                Act::Reach { element: t.element },
                Act::Type { text: GO.into() },
                Act::Keys {
                    chord: vec!["enter".into()],
                },
            ];
            let why = "Its usage limit has lifted.".into();
            let epoch = self.epoch();
            self.offer(&t, acts, why, Source::Rule, epoch);
        }
    }

    /// Answers a limit's menu with the option that waits. A menu with none is
    /// the person's: every other option buys, upgrades or changes the model.
    pub(super) fn sit_out(&mut self, terminal: &Terminal, choices: &[Choice]) {
        let Some(at) = choices.iter().position(|c| guard::waits(&c.label)) else {
            return;
        };
        let Ok(moves) = reply(terminal, &(at + 1).to_string()) else {
            return;
        };
        let mut acts = vec![Act::Reach {
            element: terminal.element,
        }];
        acts.extend(moves);
        let why = format!("Choose \"{}\" and wait for the limit.", choices[at].label);
        let epoch = self.epoch();
        self.offer(terminal, acts, why, Source::Rule, epoch);
    }
}
