//! What Hanzo says unasked. When the person pauses, it tells them of work that
//! ended in a terminal they are not in. With no such news, the model on this
//! computer looks at what is new on the screen too, and now and then has
//! something worth saying. A yes makes it a request like any other.

use super::lock;
use super::run::Core;
use crate::brain;
use crate::{Caller, Event, Hint, State, Terminal};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Nobody is there to be told after this long without a touch.
const AWAY: Duration = Duration::from_secs(60);
/// How long a hint stands.
const STAY: Duration = Duration::from_secs(45);
/// Work over sooner than this, in seconds, goes unremarked.
const LONG: u64 = 60;
/// Hints remembered, so none is said twice.
const SAID: usize = 8;
/// The longest a run of refusals keeps Hanzo quiet.
const MUTE: Duration = Duration::from_secs(3600);

/// What has been hinted, and when to hint again.
pub(super) struct Hints {
    open: Option<(Hint, Instant)>,
    said: VecDeque<String>,
    /// What was on the screen at the last look, and when that was.
    seen: String,
    looked: Instant,
    /// Nothing is said before this.
    quiet: Instant,
    /// How long it stays quiet after a hint: twice as long for each one turned down.
    gap: Duration,
    /// When the work under way in each terminal was first seen, in Unix seconds.
    began: HashMap<u64, u64>,
    /// Terminals whose work is over and the person not told, the latest last.
    ended: Vec<u64>,
    /// Terminals seen before.
    met: HashSet<u64>,
}

impl Hints {
    pub(super) fn new(gap: Duration) -> Hints {
        let now = Instant::now();
        Hints {
            open: None,
            said: VecDeque::new(),
            seen: String::new(),
            looked: now,
            quiet: now + gap / 4,
            gap,
            began: HashMap::new(),
            ended: Vec::new(),
            met: HashSet::new(),
        }
    }
}

impl Core {
    /// The hint the person may answer now.
    pub(super) fn hinted(&self) -> Option<u64> {
        self.hints.open.as_ref().map(|(hint, _)| hint.id)
    }

    fn show(&mut self, hint: Option<Hint>) {
        lock(&self.shared.state).hint.clone_from(&hint);
        self.emit(Event::Hint { hint });
    }

    /// Takes the hint away.
    pub(super) fn unhint(&mut self) -> Option<Hint> {
        let (hint, _) = self.hints.open.take()?;
        self.show(None);
        Some(hint)
    }

    /// One the person left alone goes away by itself.
    pub(super) fn fade(&mut self) {
        let over = |(_, at): &(Hint, Instant)| at.elapsed() >= STAY;
        if self.hints.open.as_ref().is_some_and(over) {
            self.unhint();
        }
    }

    /// The person's yes or no to the hint `id`; false when it is not one.
    pub(super) fn heed(&mut self, id: u64, allow: bool, at: Instant, epoch: u64) -> bool {
        if self.hinted() != Some(id) {
            return false;
        }
        let Some(hint) = self.unhint() else {
            return false;
        };
        self.hints.gap = match allow {
            true => self.pace.gap,
            false => (self.hints.gap * 2).min(MUTE.max(self.pace.gap)),
        };
        self.hints.quiet = Instant::now() + self.hints.gap;
        if allow && !hint.request.is_empty() {
            let goal = self.shared.goals.fetch_add(1, Ordering::SeqCst) + 1;
            let turn = self.shared.turn.fetch_add(1, Ordering::SeqCst) + 1;
            self.ask(goal, Caller::Person, &hint.request, at, epoch, turn);
        }
        true
    }

    /// Takes down which terminals are at work, and which no longer are.
    pub(super) fn note(&mut self, terminals: &[Terminal]) {
        let now = self.parts.watch.now();
        let Hints {
            began, ended, met, ..
        } = &mut self.hints;
        let there = |id: &u64| terminals.iter().any(|t| t.element == *id);
        began.retain(|id, _| there(id));
        ended.retain(there);
        met.retain(there);
        for t in terminals.iter().filter(|t| !t.own) {
            // One that was asking before Hanzo came still needs an answer.
            if met.insert(t.element) && t.state == State::Asking {
                ended.push(t.element);
            }
            match t.state {
                State::Working => {
                    began.entry(t.element).or_insert(now);
                    ended.retain(|id| *id != t.element);
                }
                // Its limit lifts by itself, and the work goes on.
                State::Waiting => {}
                State::Asking | State::Failed | State::Idle => {
                    let long = |from| t.state == State::Asking || now.saturating_sub(from) >= LONG;
                    if began.remove(&t.element).is_some_and(long) {
                        ended.push(t.element);
                    }
                }
            }
        }
    }

    /// What to say of a terminal that needs the person, else one that failed,
    /// else the latest that is done.
    fn news(&mut self) -> Option<(String, String)> {
        while !self.hints.ended.is_empty() {
            let (at, place) = (self.hints.ended.iter().enumerate())
                .filter_map(|(at, id)| {
                    Some((at, self.shown.iter().position(|t| t.element == *id)?))
                })
                .max_by_key(|&(at, place)| {
                    let urgent = match self.shown[place].state {
                        State::Asking => 2,
                        State::Failed => 1,
                        _ => 0,
                    };
                    (urgent, at)
                })?;
            let id = self.hints.ended.remove(at);
            // Whoever is in it sees for themselves.
            if !self.focused(id).unwrap_or(false) {
                return Some(self.parts.brain.news(place, &self.shown[place]));
            }
        }
        None
    }

    /// Says something unasked, and keeps quiet for a while after.
    fn tell(&mut self, text: String, request: String) {
        self.hints.quiet = Instant::now() + self.hints.gap;
        let id = self.number();
        let hint = Hint { id, text, request };
        self.hints.open = Some((hint.clone(), Instant::now()));
        self.show(Some(hint));
    }

    /// Tells the person who has paused what is news, else looks where they have
    /// paused, once a pause, and says what would help them, if anything would.
    pub(super) fn hint(&mut self, idle: Duration) {
        let now = Instant::now();
        // Nobody there, or Hanzo is at work, or waits for the person as it is.
        if idle >= AWAY
            || now < self.hints.quiet
            || self.busy()
            || self.open.is_some()
            || self.hints.open.is_some()
            || self.last_held().is_some()
        {
            return;
        }
        if let Some((text, request)) = self.news() {
            return self.tell(text, request);
        }
        let ago = now - self.hints.looked;
        // Looked at already, or a terminal is the person's to answer first.
        if ago < self.pace.look || ago < idle || self.shown.iter().any(|t| t.state == State::Asking)
        {
            return;
        }
        self.hints.looked = now;
        let Ok(screen) = self.look() else {
            return;
        };
        let seen = brain::seen(&screen);
        if seen == self.hints.seen {
            return;
        }
        self.hints.seen.clone_from(&seen);
        let (epoch, turn) = (self.epoch(), self.shared.turn.load(Ordering::SeqCst));
        let shared = self.shared.clone();
        // A request of the person's ends the thought.
        let mut wanted = || {
            shared.epoch.load(Ordering::SeqCst) == epoch
                && shared.turn.load(Ordering::SeqCst) == turn
        };
        // With no model, or one that fails, there is nothing to say.
        let said = self
            .parts
            .brain
            .hint(&seen, self.hints.said.make_contiguous(), &mut wanted);
        let Ok(Some((text, request))) = said else {
            return;
        };
        if !wanted() {
            return;
        }
        self.hints.said.truncate(SAID - 1);
        self.hints.said.push_front(text.clone());
        self.tell(text, request);
    }
}
