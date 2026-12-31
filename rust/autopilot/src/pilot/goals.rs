//! The goals: whose turn it is, what each holds, and every change saved. One
//! works the screen at a time; goals that only touch different terminals take
//! turns side by side.

use super::run::{Core, Job, Sight};
use super::{lock, Parts, Timing, Took, TIMED};
use crate::brain::{self, Goal, Next, Said, Screen, Status, Wait, STEPS};
use crate::{Caller, Event, Risk};
use crate::{Terminal, Window};
use anyhow::Result;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a named control may take to appear.
const PATIENCE: Duration = Duration::from_millis(500);
/// How far back the pointer is remembered.
const TRAIL: Duration = Duration::from_secs(3);

/// An unfinished goal in hand.
pub(super) struct Run {
    goal: Goal,
    /// Input newer than this is the person taking over.
    since: Instant,
    epoch: u64,
    /// The person's request it was, to tell when a newer one replaced it.
    turn: u64,
    screen: bool,
    terminals: HashSet<u64>,
    /// What it needs is another's until that one lets go.
    blocked: bool,
    /// Its step waits for the person to be quiet.
    parked: bool,
    /// Looks in a row that found nothing to do.
    looks: usize,
    /// Where the pointer was when the words were spoken.
    point: Option<(i32, i32)>,
    /// When the words came, and what has been spent on them since.
    began: Instant,
    took: Took,
    /// It waited on the person or on something to happen: its time is theirs.
    waited: bool,
}

impl Run {
    fn new(goal: Goal, since: Instant, epoch: u64) -> Run {
        Run {
            goal,
            since,
            epoch,
            turn: 0,
            screen: false,
            terminals: HashSet::new(),
            blocked: false,
            parked: false,
            looks: 0,
            point: None,
            began: since,
            took: Took::default(),
            waited: false,
        }
    }

    fn runnable(&self) -> bool {
        !self.blocked
            && !self.parked
            && self.goal.wait.is_none()
            && matches!(self.goal.state, Status::Waiting | Status::Working)
    }
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn awaited(wait: &Wait) -> String {
    match wait {
        Wait::Terminal { name, .. } => format!("waiting for {name} to finish"),
        Wait::Window { name } => format!("waiting for the window \"{name}\""),
        Wait::Time { .. } => "waiting until its time".into(),
    }
}

impl Core {
    /// Takes up the goals left unfinished.
    pub(super) fn resume(&mut self) {
        let store = &self.parts.store;
        let found = store
            .last_goal()
            .and_then(|last| Ok((last, store.unfinished()?)));
        let (last, goals) = match found {
            Ok(found) => found,
            Err(e) => return self.pause(format!("the goals could not be read: {e}")),
        };
        self.shared.goals.store(last, Ordering::SeqCst);
        for mut goal in goals {
            goal.resume();
            // What was redacted on the way to disk cannot be typed again.
            let lost = goal
                .parts
                .iter()
                .any(|p| p.state != Status::Done && p.text.contains(hanzo_redact::REDACTED));
            if lost {
                goal.state = Status::Held;
                goal.ask = Some("A secret in it was not saved; say that part again.".into());
            }
            let id = goal.id;
            let mut run = Run::new(
                goal,
                Instant::now(),
                self.shared.epoch.load(Ordering::SeqCst),
            );
            // What it took before the restart is not known.
            run.waited = true;
            self.goals.insert(id, run);
            self.save(id);
        }
    }

    /// Writes a goal down and tells whoever listens.
    fn save(&mut self, id: u64) {
        let Some(run) = self.goals.get_mut(&id) else {
            return;
        };
        run.goal.updated = now();
        if let Err(e) = self.parts.store.keep(&run.goal) {
            self.pause(format!("the goal could not be saved: {e}"));
            return;
        }
        let goal = self.goals.get(&id).map(|r| r.goal.view());
        if let Some(goal) = goal {
            self.shared.publish(&Event::Goal { goal });
        }
    }

    /// Changes a goal in hand and saves it; nothing for standing work.
    fn change(&mut self, id: u64, change: impl FnOnce(&mut Run)) {
        if let Some(run) = self.goals.get_mut(&id) {
            change(run);
            self.save(id);
        }
    }

    /// Those waiting for what another held may try again.
    fn free(&mut self, but: u64) {
        for (id, run) in &mut self.goals {
            if *id != but {
                run.blocked = false;
            }
        }
    }

    /// Counts time spent on a goal.
    pub(super) fn timed(&mut self, id: u64, spent: impl FnOnce(&mut Took)) {
        if let Some(run) = self.goals.get_mut(&id) {
            spent(&mut run.took);
        }
    }

    /// Records how long a goal that came to its end took.
    fn clock(&mut self, id: u64) {
        let Some(run) = self.goals.get(&id).filter(|r| !r.waited) else {
            return;
        };
        if self.took.len() == TIMED {
            self.took.pop_front();
        }
        self.took.push_back(Took {
            total: millis(run.began),
            ..run.took
        });
        lock(&self.shared.state).timing = Timing::of(&self.took);
    }

    /// Notes where the pointer is as words of a request arrive.
    fn mark_pointer(&mut self, at: Instant) {
        while self
            .trail
            .front()
            .is_some_and(|(then, _)| at.saturating_duration_since(*then) > TRAIL)
        {
            self.trail.pop_front();
        }
        if let Ok(point) = self.parts.native.pointer() {
            self.trail.push_back((at, point));
        }
    }

    /// The words of a request so far: what they will need is made ready.
    /// Nothing is done.
    pub(super) fn early(&mut self, text: &str, at: Instant) {
        self.mark_pointer(at);
        let words = match brain::heard(text) {
            Said::Request | Said::Question => text.to_string(),
            Said::Instead(rest) => rest,
            _ => return,
        };
        // While a goal works the screen, what is on it now will not be.
        if self.busy() {
            return;
        }
        // A screen that cannot be read is reported when the request is made.
        let Ok(screen) = self.look() else {
            return;
        };
        let epoch = self.epoch();
        let Parts { brain, native, .. } = &mut self.parts;
        let mut sight = Sight {
            native: native.as_mut(),
            rect: screen.window.as_ref().map(|w| w.rect),
            shared: self.shared.clone(),
            epoch,
            turn: None,
            point: self.trail.front().map(|(_, point)| *point),
        };
        brain.early(&words, &screen, &mut sight);
    }

    /// A goal is over.
    pub(super) fn end(&mut self, id: u64, state: Status, last: &str) {
        if matches!(state, Status::Done | Status::Failed) {
            self.clock(id);
        }
        self.change(id, |run| {
            run.goal.state = state;
            if state != Status::Done {
                run.goal.mark(state);
            }
            run.goal.last = last.to_string();
            run.goal.ask = None;
            run.goal.step = None;
            run.goal.wait = None;
        });
        if self.open == Some(id) {
            self.open = None;
        }
        if self.goals.remove(&id).is_some() {
            self.free(id);
        }
    }

    pub(super) fn end_all(&mut self) {
        let ids: Vec<u64> = self.goals.keys().copied().collect();
        for id in ids {
            self.end(id, Status::Stopped, "stopped");
        }
    }

    /// Holds a goal for the person, with what it wants to know.
    pub(super) fn ask_person(&mut self, id: u64, question: String) {
        self.change(id, |run| {
            run.waited = true;
            run.goal.state = Status::Held;
            run.goal.last.clone_from(&question);
            run.goal.ask = Some(question);
            run.goal.step = None;
            run.screen = false;
        });
        self.free(id);
    }

    /// Its step is with the person.
    pub(super) fn holding(&mut self, id: u64, step: u64, reason: &str) {
        self.change(id, |run| {
            run.waited = true;
            run.goal.state = Status::Held;
            run.goal.step = Some(step);
            run.goal.ask = None;
            run.goal.last = reason.to_string();
            run.screen = false;
        });
        self.free(id);
    }

    /// Its step was never sent: the goal chooses it again.
    pub(super) fn unsent(&mut self, id: u64) {
        self.change(id, |run| run.goal.unsent());
    }

    /// A held step went away unanswered: the goal chooses again.
    pub(super) fn released(&mut self, id: u64, step: u64) {
        if self
            .goals
            .get(&id)
            .is_some_and(|r| r.goal.step == Some(step))
        {
            self.change(id, |run| {
                run.goal.step = None;
                run.goal.state = Status::Waiting;
            });
        }
    }

    pub(super) fn goal_of(&self, step: u64) -> Option<u64> {
        self.goals
            .iter()
            .find(|(_, r)| r.goal.step == Some(step))
            .map(|(id, _)| *id)
    }

    /// The held or parked step is about to run.
    pub(super) fn allowed(&mut self, job: &Job) {
        let (terminal, since) = (job.step.terminal, job.since);
        self.change(job.goal, |run| {
            run.goal.state = Status::Working;
            run.goal.step = None;
            run.goal.ask = None;
            run.since = since;
            run.parked = false;
            run.blocked = false;
            match terminal {
                Some(element) => {
                    run.terminals.insert(element);
                }
                None => run.screen = true,
            }
        });
    }

    pub(super) fn park(&mut self, id: u64) {
        self.change(id, |run| {
            run.parked = true;
            run.waited = true;
            run.goal.state = Status::Waiting;
            run.goal.last = "you are using the computer".into();
        });
    }

    pub(super) fn unpark(&mut self) {
        for run in self.goals.values_mut() {
            run.parked = false;
        }
    }

    pub(super) fn done(&mut self, id: u64, detail: &str) {
        self.change(id, |run| {
            run.goal.ran();
            run.goal.last = detail.to_string();
            run.looks = 0;
        });
        // Nothing is read once the last act asked for has been sent.
        if self.spent(id) {
            self.end(id, Status::Done, detail);
        }
    }

    /// Whether the act just taken was all the goal had to do.
    pub(super) fn spent(&self, id: u64) -> bool {
        self.goals.get(&id).is_some_and(|r| r.goal.spent())
    }

    /// A step did not work. A quick request ends there, unless it was only
    /// looking around.
    pub(super) fn missed(&mut self, id: u64, why: &str) {
        let over = |r: &Run| !r.goal.long() && !r.goal.looking();
        if self.goals.get(&id).is_some_and(over) {
            return self.end(id, Status::Failed, why);
        }
        self.persist(id, why);
    }

    /// Keeps a goal going past a step that did not work: twice for a part and
    /// the person is asked.
    pub(super) fn persist(&mut self, id: u64, why: &str) {
        let mut stalled = false;
        self.change(id, |run| {
            run.goal.missed();
            run.goal.last = why.to_string();
            stalled = run.goal.stalled();
        });
        if stalled {
            self.ask_person(id, why.to_string());
            self.say(id, why);
        }
    }

    pub(super) fn claimed(&self, terminal: u64) -> bool {
        self.goals.values().any(|r| r.terminals.contains(&terminal))
    }

    /// A quick request of the person that a newer one replaced.
    fn replaced(&self, run: &Run, turn: u64) -> bool {
        run.goal.by == Caller::Person && !run.goal.long() && run.turn != turn
    }

    /// Whether the person has asked for something else since.
    pub(super) fn superseded(&self, id: u64) -> bool {
        let turn = self.shared.turn.load(Ordering::SeqCst);
        self.goals.get(&id).is_some_and(|r| self.replaced(r, turn))
    }

    /// The person took up this goal again with a yes.
    pub(super) fn keep_on(&mut self, id: u64) {
        let turn = self.heard;
        if let Some(run) = self.goals.get_mut(&id) {
            run.turn = turn;
        }
    }

    /// Words that replace nothing: what is under way carries on.
    fn keep_all(&mut self) {
        let turn = self.heard;
        for run in self.goals.values_mut() {
            run.turn = turn;
        }
    }

    /// Ends the person's quick requests under way.
    pub(super) fn end_quick(&mut self, why: &str) {
        let ids: Vec<u64> = self
            .goals
            .iter()
            .filter(|(_, r)| r.goal.by == Caller::Person && !r.goal.long())
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.end_held(why, |job| job.goal == id);
            self.waiting.retain(|job| job.goal != id);
            self.end(id, Status::Stopped, why);
        }
    }

    /// A request. From the person it may instead be a yes or a no to a held
    /// step, or the answer to a question.
    pub(super) fn ask(
        &mut self,
        id: u64,
        by: Caller,
        text: &str,
        at: Instant,
        epoch: u64,
        turn: u64,
    ) {
        if !self.live(epoch) {
            return;
        }
        lock(&self.shared.state).paused = None;
        self.failed.clear();
        let mut text = text.to_string();
        if by == Caller::Person {
            self.heard = turn;
            let last = self.last_held();
            match brain::heard(&text) {
                Said::Nothing | Said::Stop => return,
                Said::Yes => {
                    let Some((step, risk)) = last else {
                        // What Hanzo just said may be what is meant.
                        let hint = self.hinted().unwrap_or(0);
                        self.heed(hint, true, at, epoch);
                        return;
                    };
                    // A word is never enough for what cannot be undone.
                    if risk == Risk::Final {
                        return self.reply("That one needs a click or a key press.");
                    }
                    return self.answer(step, true, false, at, epoch);
                }
                Said::No => {
                    if let Some(open) = self.open {
                        self.end(open, Status::Stopped, "you turned it down");
                    }
                    self.unask();
                    if let Some(step) = last.map(|(step, _)| step).or(self.hinted()) {
                        self.answer(step, false, false, at, epoch);
                    }
                    return;
                }
                Said::Instead(rest) => {
                    if let Some(open) = self.open {
                        self.end(open, Status::Stopped, "you turned it down");
                    }
                    self.unask();
                    if let Some((step, _)) = last {
                        let goal = self.goal_of(step);
                        self.end_held("you turned it down", |job| job.step.id == step);
                        self.end(goal.unwrap_or(0), Status::Stopped, "you turned it down");
                    }
                    text = rest;
                }
                Said::Question => {}
                Said::Request => {
                    let open = self.open.and_then(|open| {
                        let run = self.goals.get(&open)?;
                        Some((open, run.goal.ask.clone()?))
                    });
                    if let Some((open, question)) = open {
                        let picks = self
                            .look()
                            .is_ok_and(|screen| self.parts.brain.picks(&text, &screen));
                        if picks {
                            self.keep_all();
                            return self.said(open, by, &text, at, epoch);
                        }
                        // A few words that name no act are an answer that fits
                        // nothing: the question stands.
                        if !brain::commands(&text) && text.split_whitespace().count() <= 6 {
                            self.keep_all();
                            return self.say(open, question);
                        }
                        self.unask();
                    }
                }
            }
            self.unhint();
            if brain::heard(&text) != Said::Question {
                self.lent.clear();
                self.waiting.retain(|job| job.goal != 0);
                self.end_held("you asked for something else", |job| {
                    !job.asked.is_empty() && job.goal == 0
                });
                self.end_quick("you asked for something else");
                self.unpark();
            }
        }
        // What "this" means is under the pointer as it was when it was said.
        let point = (by == Caller::Person)
            .then(|| {
                self.mark_pointer(at);
                let first = self.trail.front().map(|(_, point)| *point);
                self.trail.clear();
                first
            })
            .flatten();
        let mut goal = Goal::new(&text);
        let blank = Screen::default();
        if goal
            .parts
            .iter()
            .any(|p| self.parts.brain.secret(&p.text, &blank))
        {
            goal.hide();
        }
        goal.id = id;
        goal.by = by;
        goal.created = now();
        let mut run = Run::new(goal, at, epoch);
        run.turn = turn;
        run.point = point;
        self.goals.insert(id, run);
        self.save(id);
    }

    /// The person's words for a held goal.
    pub(super) fn said(&mut self, id: u64, by: Caller, text: &str, at: Instant, epoch: u64) {
        if !self.live(epoch) {
            return;
        }
        if !self
            .goals
            .get(&id)
            .is_some_and(|r| r.goal.state == Status::Held)
        {
            return self.say(id, "That goal is not waiting for an answer.");
        }
        self.drop_held(|job| job.goal == id);
        lock(&self.shared.state).paused = None;
        self.failed.clear();
        let secret = self.parts.brain.secret(text, &Screen::default());
        self.change(id, |run| {
            if secret {
                run.goal.hide();
            }
            run.goal.answer(text);
            // Words from elsewhere are not the person's own from here on.
            if by != Caller::Person {
                run.goal.by = by;
            }
            run.since = at;
            run.epoch = epoch;
            run.blocked = false;
            run.looks = 0;
        });
    }

    pub(super) fn halt(&mut self, id: u64) {
        self.drop_held(|job| job.goal == id);
        self.waiting.retain(|job| job.goal != id);
        self.end(id, Status::Stopped, "stopped");
    }

    /// Whether a goal can take a step now.
    pub(super) fn busy(&self) -> bool {
        self.goals.values().any(Run::runnable)
    }

    /// When to look up next: the terminals at `tick`, or a goal's time sooner.
    pub(super) fn due(&self, tick: Instant) -> Instant {
        let at = self
            .goals
            .values()
            .filter_map(|r| match r.goal.wait {
                Some(Wait::Time { at }) => Some(at),
                _ => None,
            })
            .min();
        match at {
            Some(at) => {
                let at = UNIX_EPOCH + Duration::from_secs(at);
                let left = at.duration_since(SystemTime::now()).unwrap_or_default();
                Instant::now()
                    .checked_add(left)
                    .map_or(tick, |at| at.min(tick))
            }
            None => tick,
        }
    }

    /// Wakes the goals whose time has come.
    pub(super) fn alarm(&mut self) {
        let due = |w: &Option<Wait>| matches!(w, Some(Wait::Time { at }) if *at <= now());
        if self.goals.values().any(|r| due(&r.goal.wait)) {
            self.rouse(&[], &[], true);
        }
    }

    /// Wakes the goals whose terminal finished or whose window appeared. The
    /// windows are listed only when the desktop reports a change.
    pub(super) fn wake(&mut self, terminals: &[Terminal]) {
        let waits = |f: fn(&Wait) -> bool| {
            self.goals
                .values()
                .any(|r| r.goal.wait.as_ref().is_some_and(f))
        };
        let window = waits(|w| matches!(w, Wait::Window { .. }));
        if !window && !waits(|w| matches!(w, Wait::Terminal { .. })) {
            return;
        }
        let mut windows = Vec::new();
        if window && matches!(self.parts.native.wait(Duration::ZERO), Ok(true)) {
            windows = self.parts.native.windows().unwrap_or_default();
        }
        self.rouse(terminals, &windows, false);
    }

    /// Ends every wait that has happened; `timed` when only times are told.
    fn rouse(&mut self, terminals: &[Terminal], windows: &[Window], timed: bool) {
        let ids: Vec<u64> = self.goals.keys().copied().collect();
        for id in ids {
            let Some(run) = self.goals.get_mut(&id) else {
                continue;
            };
            if timed && !matches!(run.goal.wait, Some(Wait::Time { .. })) {
                continue;
            }
            if run.goal.woke(terminals, windows, now()) {
                run.since = Instant::now();
                run.goal.last = "what it waited for happened".into();
                self.save(id);
            }
        }
    }

    /// The oldest that can go, so requests are carried out in order; while it
    /// is one working in terminals, the others take turns beside it.
    fn whose(&self) -> Option<u64> {
        let next = |after: u64| {
            self.goals
                .iter()
                .filter(|(_, r)| r.runnable())
                .map(|(id, _)| *id)
                .find(|id| *id > after)
        };
        let first = next(0)?;
        if self.goals.get(&first)?.terminals.is_empty() {
            return Some(first);
        }
        next(self.last).or(Some(first))
    }

    /// One step of the goal whose turn it is.
    pub(super) fn advance(&mut self) {
        let Some(id) = self.whose() else {
            return;
        };
        self.last = id;
        let Some((since, epoch)) = self.goals.get(&id).map(|r| (r.since, r.epoch)) else {
            return;
        };
        // A stop on its way ends it.
        if !self.live(epoch) || lock(&self.shared.halted).contains(&id) {
            return self.end(id, Status::Stopped, "stopped");
        }
        let began = Instant::now();
        self.calm();
        let looked = self.look();
        let spent = millis(began);
        self.timed(id, |took| took.looking += spent);
        let screen = match looked {
            Ok(screen) => screen,
            Err(e) => {
                let why = format!("The screen could not be read: {e}");
                self.ask_person(id, why.clone());
                return self.say(id, why);
            }
        };
        let Some(mut goal) = self.goals.get(&id).map(|r| r.goal.clone()) else {
            return;
        };
        goal.patience = PATIENCE;
        let quick = (goal.by == Caller::Person && !goal.long())
            .then(|| self.goals.get(&id).map(|r| r.turn))
            .flatten();
        let point = self.goals.get(&id).and_then(|r| r.point);
        let began = Instant::now();
        let next: Result<Next> = {
            let Parts { brain, native, .. } = &mut self.parts;
            let rect = screen.window.as_ref().map(|w| w.rect);
            let mut sight = Sight {
                native: native.as_mut(),
                rect,
                shared: self.shared.clone(),
                epoch,
                // Only a quick request of the person is replaced by their next.
                turn: quick,
                point,
            };
            goal.next(brain, &screen, &mut sight)
        };
        let spent = millis(began);
        self.timed(id, |took| took.deciding += spent);
        if !self.live(epoch) || lock(&self.shared.halted).contains(&id) {
            return self.end(id, Status::Stopped, "stopped");
        }
        if self.superseded(id) {
            return;
        }
        match next {
            Ok(Next::Act(plan)) => {
                let mut job = self.job(plan, &screen, goal.asked(), since, epoch);
                job.goal = id;
                job.by = goal.by.clone();
                let terminal = job.step.terminal;
                let taken = self.goals.iter().any(|(other, r)| {
                    *other != id
                        && match terminal {
                            Some(t) => r.screen || r.terminals.contains(&t),
                            None => r.screen || !r.terminals.is_empty(),
                        }
                });
                if taken {
                    // It lets go of what it had, so two never wait on each other,
                    // and chooses again when its turn comes.
                    self.change(id, |run| {
                        run.blocked = true;
                        run.screen = false;
                        run.terminals.clear();
                        run.goal.state = Status::Waiting;
                        run.goal.last = "waiting for another goal".into();
                    });
                    return self.free(id);
                }
                goal.state = Status::Working;
                goal.mark(Status::Working);
                goal.ask = None;
                goal.last.clone_from(&job.step.why);
                // Saved before anything is sent.
                self.change(id, |run| {
                    run.goal = goal;
                    run.looks = 0;
                    match terminal {
                        Some(t) => {
                            run.terminals.insert(t);
                        }
                        None => run.screen = true,
                    }
                });
                self.put(job);
            }
            Ok(Next::Say(text)) => {
                goal.last.clone_from(&text);
                self.change(id, |run| run.goal = goal);
                self.say(id, text);
            }
            Ok(Next::Look) => {
                let mut long = false;
                if let Some(run) = self.goals.get_mut(&id) {
                    run.goal = goal;
                    run.looks += 1;
                    long = run.looks > STEPS;
                }
                if long {
                    let why = "That did not get anywhere.".to_string();
                    self.ask_person(id, why.clone());
                    self.say(id, why);
                }
            }
            Ok(Next::Await(limit)) => {
                if let Some(run) = self.goals.get_mut(&id) {
                    run.goal = goal;
                }
                if let Err(e) = self.parts.native.wait(limit) {
                    let why = format!("The screen could not be watched: {e}");
                    self.ask_person(id, why.clone());
                    self.say(id, why);
                }
            }
            Ok(Next::Done(text)) => {
                self.change(id, |run| run.goal = goal);
                self.end(id, Status::Done, &text);
            }
            Ok(Next::Wait) => {
                goal.state = Status::Waiting;
                goal.last = goal.wait.as_ref().map(awaited).unwrap_or_default();
                self.change(id, |run| {
                    run.goal = goal;
                    run.screen = false;
                    run.waited = true;
                });
                self.free(id);
                // It may have happened already.
                self.rouse(&screen.terminals, &screen.windows, false);
            }
            Ok(Next::Ask(text)) => {
                if goal.by == Caller::Person {
                    self.open = Some(id);
                }
                self.change(id, |run| run.goal = goal);
                self.ask_person(id, text.clone());
                self.say(id, text);
            }
            Ok(Next::Stuck(text)) => {
                if goal.refused() {
                    self.change(id, |run| run.goal = goal);
                    self.end(id, Status::Failed, &text);
                    return self.say(id, text);
                }
                goal.stall();
                // Long work looks once more; a quick request asks at once.
                let stalled = goal.stalled() || !goal.long();
                self.change(id, |run| run.goal = goal);
                if stalled {
                    self.ask_person(id, text.clone());
                    self.say(id, text);
                }
            }
            Err(e) => {
                let why = e.to_string();
                self.ask_person(id, why.clone());
                self.say(id, why);
            }
        }
    }
}
