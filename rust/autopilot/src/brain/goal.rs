//! A goal: the person's words, the parts they come to, and where each stands.
//! A step, a new look, the next step. At most twenty steps for a part, a step
//! that failed is not taken again on that screen, and what is not showing is looked for
//! before giving up. The whole record is saved, so it outlives the process.

use super::find::{self, Name};
use super::lang::{self, say};
use super::plan::{self, Ahead, Past};
use super::refer;
use super::rules::{self, Out};
use super::{Brain, Eyes, Pick, Plan, Screen, Thought};
use crate::{Act, Caller, Role, Source, State, Terminal, Window};
use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::time::{Duration, Instant};

/// Steps one part may take.
pub const STEPS: usize = 20;
/// Times a list is scrolled for one part before looking elsewhere.
const SCROLLS: usize = 5;
/// Times a part may make no progress before the person is asked.
const STALLS: u32 = 2;

/// What the caller does now.
#[derive(Debug)]
pub enum Next {
    /// Run it, look again, ask for the next.
    Act(Plan),
    /// Tell the person, look again, ask for the next.
    Say(String),
    /// The person has to choose; give the answer to `Goal::answer`.
    Ask(String),
    /// Nothing to do until what `Goal::wait` names happens.
    Wait,
    /// Nothing to do on this look; look again.
    Look,
    /// What is named is not there yet; look again when the screen changes,
    /// at the latest after this long.
    Await(Duration),
    Done(String),
    Stuck(String),
}

/// Where a goal or one of its parts stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Waiting,
    Working,
    /// For the person.
    Held,
    Done,
    Failed,
    Stopped,
}

impl Status {
    /// Nothing more happens to it.
    pub fn over(self) -> bool {
        matches!(self, Status::Done | Status::Failed | Status::Stopped)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub text: String,
    pub state: Status,
    pub steps: usize,
}

impl Part {
    fn new(text: String) -> Part {
        Part {
            text,
            state: Status::Waiting,
            steps: 0,
        }
    }
}

/// What a goal sleeps on, without a model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "for", rename_all = "snake_case")]
pub enum Wait {
    /// A terminal finishing what it runs.
    Terminal { terminal: u64, name: String },
    /// A window whose title or application holds `name`.
    Window { name: String },
    /// Unix seconds.
    Time { at: u64 },
}

/// The step chosen last, until a look has judged it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Last {
    key: u64,
    why: u64,
    print: u64,
    /// The part is over once the screen has taken the act.
    finishes: bool,
    then: Option<String>,
    /// Looking around: no change means it led nowhere.
    looking: bool,
    /// The process ended before the step was seen to be sent.
    unsure: bool,
}

/// What carries a goal from one look to the next. Hashes, so nothing typed is
/// kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Memo {
    /// Acts that led nowhere in the present part, and the screen each was on.
    failed: HashSet<(u64, u64)>,
    /// An act missed, or a rule refused, and nothing has been seen to work
    /// since: a model's word that the goal is reached is not taken.
    unmet: bool,
    /// Steps of the present part recorded as done.
    ran: HashSet<u64>,
    /// Those done before a restart: never taken again.
    barred: HashSet<u64>,
    /// Places already looked in for the present part.
    looked: HashSet<String>,
    scrolls: usize,
    last: Option<Last>,
    /// What a model has had done for the present part. Its result is on the
    /// screen, so the same again adds nothing.
    chosen: HashSet<u64>,
    /// A switch was just flipped for the present part.
    flipped: bool,
    tongue: usize,
    stalls: u32,
    /// Zen wrote the parts, so it says what comes after them.
    planned: bool,
    /// Zen is to say what comes next.
    over: bool,
    /// Zen saw the goal reached.
    proved: bool,
    /// The present part is a wait.
    held: bool,
    /// The controls the parts were written for; 0 for the person's own words.
    kept: u64,
    /// What Zen chose on each screen: the same again leads nowhere new.
    asked: HashSet<u64>,
    /// Times Zen was asked.
    rounds: usize,
    /// Parts that changed nothing, since the last that did.
    #[serde(skip)]
    vain: Vec<String>,
    /// What is on the screen, and what was when the last step was chosen.
    #[serde(skip)]
    now: Vec<String>,
    #[serde(skip)]
    before: Vec<String>,
    /// The rules said no.
    refused: bool,
    /// Words in it are meant for a password field, so it is not written down.
    #[serde(skip)]
    private: bool,
    /// What the person added when asked.
    answers: Vec<String>,
    /// For a terminal wait: its text when the wait began, and whether it worked.
    tail: u64,
    worked: bool,
    /// When the wait for the present part's control ends.
    #[serde(skip)]
    awaited: Option<Instant>,
    /// What the last act may still be bringing up.
    #[serde(skip)]
    coming: Coming,
}

/// What may still appear after an act, which says how long to look at this
/// screen before looking elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Coming {
    /// Nothing: the screen stands as it was.
    #[default]
    Nothing,
    /// An application's window, which fills at once or soon after.
    Window,
    /// Whatever a press or a page brings.
    Anything,
}

impl Coming {
    fn from(acts: &[Act]) -> Coming {
        match acts {
            [Act::Focus { .. } | Act::Move { .. } | Act::Scroll { .. }] => Coming::Nothing,
            [Act::Open { target }] if !target.contains("://") => Coming::Window,
            _ => Coming::Anything,
        }
    }

    /// How much of the patience goes by before looking elsewhere.
    fn wait(self, patience: Duration) -> Duration {
        match self {
            Coming::Nothing => Duration::ZERO,
            Coming::Window => patience / 4,
            Coming::Anything => patience,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub id: u64,
    /// The person's words.
    pub text: String,
    #[serde(deserialize_with = "caller")]
    pub by: Caller,
    pub state: Status,
    pub parts: Vec<Part>,
    pub steps: usize,
    /// What happened last.
    pub last: String,
    /// The question it is held at.
    pub ask: Option<String>,
    /// The held step, as `status` lists it.
    pub step: Option<u64>,
    pub wait: Option<Wait>,
    /// Unix seconds.
    pub created: u64,
    pub updated: u64,
    /// How long a named control may take to appear.
    #[serde(skip)]
    pub patience: Duration,
    #[serde(default)]
    memo: Memo,
}

fn caller<'de, D: Deserializer<'de>>(from: D) -> std::result::Result<Caller, D::Error> {
    // Only ever read back from our own store.
    let value = Value::deserialize(from)?;
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    Ok(match value["caller"].as_str() {
        Some("person") => Caller::Person,
        Some("remote") => Caller::Remote {
            person: text("person"),
            device: text("device"),
        },
        _ => Caller::Agent { name: text("name") },
    })
}

fn hash(value: impl std::hash::Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

fn fingerprint(screen: &Screen, eyes: &dyn Eyes) -> u64 {
    let mut h = DefaultHasher::new();
    screen
        .window
        .as_ref()
        .map(|w| (w.id, &w.title))
        .hash(&mut h);
    screen.windows.len().hash(&mut h);
    for e in &screen.elements {
        (e.id, &e.name, &e.value, e.showing, e.focused, e.enabled).hash(&mut h);
        (e.rect.x, e.rect.y, e.rect.w, e.rect.h, eyes.on(e)).hash(&mut h);
    }
    h.finish()
}

fn key(acts: &[Act]) -> u64 {
    hash(format!("{acts:?}"))
}

impl Goal {
    pub fn new(request: &str) -> Goal {
        Goal {
            id: 0,
            text: request.to_string(),
            by: Caller::Person,
            state: Status::Waiting,
            parts: lang::split(request).into_iter().map(Part::new).collect(),
            steps: 0,
            last: String::new(),
            ask: None,
            step: None,
            wait: None,
            created: 0,
            updated: 0,
            patience: Duration::ZERO,
            memo: Memo {
                tongue: lang::guess(request),
                ..Memo::default()
            },
        }
    }

    /// Steps taken so far.
    pub fn steps(&self) -> usize {
        self.steps
    }

    /// The record as everyone outside sees it.
    pub fn view(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or_default();
        if let Some(map) = value.as_object_mut() {
            map.remove("memo");
        }
        value
    }

    /// Keeps its words out of the record.
    pub(crate) fn hide(&mut self) {
        self.memo.private = true;
    }

    /// The record as it is written down: what was meant for a password field
    /// is left out.
    pub(crate) fn kept(&self) -> Option<Goal> {
        self.memo.private.then(|| {
            let mut goal = self.clone();
            let hidden = hanzo_redact::REDACTED.to_string();
            goal.text.clone_from(&hidden);
            for part in &mut goal.parts {
                part.text.clone_from(&hidden);
            }
            goal.memo.answers.clear();
            goal
        })
    }

    /// Everything the person said: what the guard reads their meaning from.
    pub(crate) fn asked(&self) -> String {
        std::iter::once(&self.text)
            .chain(&self.memo.answers)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn current(&self) -> Option<usize> {
        self.parts.iter().position(|p| p.state != Status::Done)
    }

    fn part(&self) -> Option<String> {
        self.current().map(|at| self.parts[at].text.clone())
    }

    /// Marks the present part.
    pub(crate) fn mark(&mut self, state: Status) {
        if let Some(at) = self.current() {
            self.parts[at].state = state;
        }
    }

    fn rewrite(&mut self, text: String) {
        match self.current() {
            Some(at) => self.parts[at].text = text,
            None => self.parts.push(Part::new(text)),
        }
    }

    /// The person's reply to a question; nothing said means try again.
    pub fn answer(&mut self, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            self.memo.unmet = false;
            self.rewrite(text.to_string());
            self.memo.answers.push(text.to_string());
        }
        self.fresh();
        self.memo.rounds = 0;
        self.memo.asked.clear();
        self.memo.kept = 0;
        self.mark(Status::Waiting);
        self.state = Status::Waiting;
        self.memo.refused = false;
        self.ask = None;
        self.step = None;
        self.wait = None;
    }

    /// Clears what was tried for the present part.
    fn fresh(&mut self) {
        let memo = &mut self.memo;
        memo.failed.clear();
        memo.ran.clear();
        memo.barred.clear();
        memo.looked.clear();
        memo.chosen.clear();
        memo.scrolls = 0;
        memo.stalls = 0;
        memo.flipped = false;
        memo.over = false;
        memo.held = false;
        memo.vain.clear();
        memo.last = None;
        memo.awaited = None;
        if let Some(at) = self.current() {
            self.parts[at].steps = 0;
        }
    }

    fn finish(&mut self) {
        if let Some(at) = self.current() {
            let steps = self.parts[at].steps;
            self.fresh();
            self.parts[at].steps = steps;
            self.parts[at].state = Status::Done;
        }
    }

    /// The chosen step was sent and seen to take.
    pub(crate) fn ran(&mut self) {
        if let Some(last) = &mut self.memo.last {
            let why = last.why;
            // A look that worked has reached nothing yet.
            if !last.looking {
                self.memo.unmet = false;
            }
            self.memo.ran.insert(why);
        }
    }

    /// The chosen step was never sent: it is chosen again.
    pub(crate) fn unsent(&mut self) {
        self.step = None;
        self.state = Status::Waiting;
        if let Some(last) = self.memo.last.take() {
            self.memo.chosen.remove(&last.key);
            self.memo.looked.retain(|why| hash(why) != last.why);
        }
    }

    /// Whether the step chosen last only looks for something.
    pub(crate) fn looking(&self) -> bool {
        self.memo.last.as_ref().is_some_and(|l| l.looking)
    }

    /// The chosen step did not work. A look that led nowhere is no setback:
    /// there may be somewhere else to look. In planned work Zen is told.
    pub(crate) fn missed(&mut self) {
        let looking = self.looking();
        if let Some(last) = self.memo.last.take() {
            self.memo.failed.insert((last.key, last.print));
        }
        if looking {
            return;
        }
        self.memo.unmet = true;
        self.memo.stalls += 1;
        if self.memo.planned {
            self.memo.vain.extend(self.part());
            self.memo.over = true;
        }
    }

    /// Counts a look that led nowhere.
    pub(crate) fn stall(&mut self) {
        self.memo.stalls += 1;
    }

    /// No progress twice: the person's turn.
    pub(crate) fn stalled(&self) -> bool {
        self.memo.stalls >= STALLS
    }

    /// Long work: kept when the person asks for something else.
    pub(crate) fn long(&self) -> bool {
        self.memo.planned || self.parts.len() > 1
    }

    pub(crate) fn refused(&self) -> bool {
        self.memo.refused
    }

    /// After a restart: what was recorded as done stays done.
    pub(crate) fn resume(&mut self) {
        let done = self.memo.ran.clone();
        self.memo.barred.extend(done);
        let sent = &self.memo.ran;
        if let Some(last) = &mut self.memo.last {
            last.unsure = !sent.contains(&last.why);
        }
        // A held step went with the process.
        if self.step.is_some() {
            self.unsent();
        }
        if self.state == Status::Working {
            self.state = Status::Waiting;
        }
    }

    /// Starts sleeping on `wait`.
    fn sleep(&mut self, wait: Wait, screen: &Screen) {
        if let Wait::Terminal { terminal, .. } = &wait {
            let found = screen.terminals.iter().find(|t| t.element == *terminal);
            self.memo.tail = found.map_or(0, |t| hash(&t.tail));
            self.memo.worked = found.is_some_and(|t| t.state == State::Working);
        }
        self.wait = Some(wait);
    }

    /// Whether what it sleeps on has happened; `wait` is cleared when it has.
    pub(crate) fn woke(&mut self, terminals: &[Terminal], windows: &[Window], now: u64) -> bool {
        let happened = match &self.wait {
            None => return false,
            Some(Wait::Time { at }) => now >= *at,
            Some(Wait::Window { name }) => {
                let name = name.to_lowercase();
                windows.iter().any(|w| {
                    w.title.to_lowercase().contains(&name) || w.app.to_lowercase().contains(&name)
                })
            }
            Some(Wait::Terminal { terminal, .. }) => {
                match terminals.iter().find(|t| t.element == *terminal) {
                    None => true,
                    Some(t) if matches!(t.state, State::Working | State::Waiting) => {
                        self.memo.worked = true;
                        false
                    }
                    Some(t) => self.memo.worked || hash(&t.tail) != self.memo.tail,
                }
            }
        };
        if happened {
            self.wait = None;
        }
        happened
    }

    fn stuck(&self, why: String) -> Next {
        Next::Stuck(say(self.memo.tongue, "m.stuck", &[("x", &why)]))
    }

    fn take(
        &mut self,
        plan: Plan,
        print: u64,
        finishes: bool,
        then: Option<String>,
        looking: bool,
    ) -> Next {
        let why = hash(&plan.why);
        if self.memo.barred.contains(&why) {
            return Next::Stuck(say(self.memo.tongue, "m.same", &[]));
        }
        if let Some(at) = self.current() {
            if self.parts[at].steps >= STEPS {
                self.memo.stalls = STALLS;
                let n = STEPS.to_string();
                return Next::Stuck(say(self.memo.tongue, "m.steps", &[("n", &n)]));
            }
            self.parts[at].steps += 1;
        }
        self.steps += 1;
        self.memo.before.clone_from(&self.memo.now);
        if !looking || then.is_some() {
            self.memo.coming = Coming::from(&plan.acts);
        }
        self.memo.last = Some(Last {
            key: key(&plan.acts),
            why,
            print,
            finishes,
            then,
            looking,
            unsure: false,
        });
        Next::Act(plan)
    }

    /// Whether these acts came to nothing on this very screen.
    fn tried(&self, acts: &[Act], print: u64) -> bool {
        self.memo.failed.contains(&(key(acts), print))
    }

    /// Whether the act just taken was all there was to do, so another look
    /// could only say so.
    pub fn spent(&self) -> bool {
        let done = |l: &Last| l.finishes && l.then.is_none();
        !self.memo.planned && self.parts.len() == 1 && self.memo.last.as_ref().is_some_and(done)
    }

    /// Looks at what the last step did.
    fn check(&mut self, print: u64) {
        let Some(last) = self.memo.last.take() else {
            return;
        };
        let same = last.print == print;
        if same && last.unsure {
            // Never seen to be sent, and nothing shows it was: chosen again.
        } else if same && (last.looking || !last.finishes) {
            self.memo.unmet |= !last.looking;
            self.memo.failed.insert((last.key, last.print));
        } else {
            if !same && !last.looking {
                self.memo.unmet = false;
            }
            if let Some(then) = last.then {
                self.rewrite(then);
            } else if last.finishes {
                self.finish();
            }
        }
    }

    /// Zen's parts, in place of those still to do.
    fn replace(&mut self, parts: Vec<String>) {
        let at = self.current().unwrap_or(self.parts.len());
        self.parts.truncate(at);
        self.parts.extend(parts.into_iter().map(Part::new));
    }

    fn texts(&self, done: bool) -> Vec<String> {
        self.parts
            .iter()
            .filter(|p| (p.state == Status::Done) == done)
            .map(|p| p.text.clone())
            .collect()
    }

    /// Whether the screen shows other controls than those the present part was
    /// written for, and nothing was done for it yet.
    fn turned(&self, controls: u64) -> bool {
        let untouched = self.current().is_some_and(|at| self.parts[at].steps == 0);
        self.memo.planned && untouched && ![0, controls].contains(&self.memo.kept)
    }

    /// No rule knows a way on from here, for the reason given. Zen is asked for
    /// one: from the person's own words, or after a part it wrote came to
    /// nothing. `None` when it found one.
    fn lost(&mut self, brain: &Brain, screen: &Screen, print: u64, why: String) -> Option<Next> {
        if self.memo.planned {
            self.memo.vain.extend(self.part());
            self.stall();
            if self.stalled() {
                return Some(Next::Stuck(why));
            }
            self.memo.over = true;
            return None;
        }
        match self.plan(brain, screen, print) {
            Ok(next) => next,
            Err(_) => Some(Next::Stuck(why)),
        }
    }

    /// Zen looks at the screen and says what comes next: more parts, a wait, or
    /// that the goal is reached. What it gives back is for the caller.
    fn plan(&mut self, brain: &Brain, screen: &Screen, print: u64) -> Result<Option<Next>> {
        let memo = &self.memo;
        let gone = |name: &&String| !memo.now.contains(name);
        let past = Past {
            done: self.texts(true),
            gone: memo.before.iter().filter(gone).cloned().collect(),
            vain: memo.vain.clone(),
        };
        let found = brain.review(&self.asked(), &past, screen)?;
        let mut again = |what: &str| {
            self.memo.rounds += 1;
            !self.memo.asked.insert(hash((print, what))) || self.memo.rounds > STEPS
        };
        match found.ahead {
            Ahead::Done => {
                if self.memo.unmet {
                    return Ok(Some(self.stuck(found.at)));
                }
                if self.memo.planned {
                    // What was still planned turned out not to be needed.
                    self.replace(Vec::new());
                }
                while self.current().is_some() {
                    self.finish();
                }
                self.memo.proved = true;
            }
            Ahead::Ask => return Ok(Some(Next::Ask(found.at))),
            Ahead::Wait(what, wait) => {
                if again(&what) {
                    return Ok(Some(self.stuck(found.at)));
                }
                self.replace(vec![what]);
                self.memo.held = true;
                if let Some(wait) = wait {
                    self.sleep(wait, screen);
                }
            }
            Ahead::Act(parts) => {
                if parts.first().is_none_or(|first| again(first)) {
                    return Ok(Some(self.stuck(found.at)));
                }
                self.replace(parts);
                self.memo.kept = plan::controls(screen);
            }
        }
        self.memo.over = false;
        self.memo.planned = true;
        Ok(None)
    }

    /// The next step, from the screen as it is now.
    pub fn next(&mut self, brain: &Brain, screen: &Screen, eyes: &mut dyn Eyes) -> Result<Next> {
        let print = fingerprint(screen, eyes);
        self.memo.now = plan::names(screen);
        self.check(print);
        let controls = plan::controls(screen);
        let mut asked = false;
        loop {
            if self.wait.is_some() {
                return Ok(Next::Wait);
            }
            // What it slept on has happened.
            if std::mem::take(&mut self.memo.held) {
                self.finish();
            }
            let over = self.current().is_none() && self.memo.planned && !self.memo.proved;
            if self.memo.over || over || self.turned(controls) {
                if let Some(next) = self.plan(brain, screen, print)? {
                    return Ok(next);
                }
                continue;
            }
            let Some(part) = self.part() else {
                return Ok(Next::Done(say(
                    self.memo.tongue,
                    "m.done",
                    &[("x", &self.texts(true).join("; "))],
                )));
            };
            let (out, tongue, switch) = brain.decide(&part, screen, eyes);
            self.memo.tongue = tongue;
            match out {
                Out::Act { plan, then } => {
                    if self.tried(&plan.acts, print) {
                        self.memo.vain.extend(self.part());
                        let same = say(tongue, "m.same", &[]);
                        if let Some(next) = self.lost(brain, screen, print, same) {
                            return Ok(next);
                        }
                        continue;
                    }
                    // A switch is done when it reads as asked, not when it was
                    // pressed.
                    self.memo.flipped |= switch;
                    let finishes = !switch && then.is_none();
                    let looking = then.is_some();
                    return Ok(self.take(plan, print, finishes, then, looking));
                }
                Out::Twins(first, rest) => {
                    let mut all = std::iter::once(first).chain(rest);
                    if let Some(plan) = all.find(|p| !self.tried(&p.acts, print)) {
                        return Ok(self.take(plan, print, true, None, false));
                    }
                    self.memo.vain.extend(self.part());
                    let same = say(tongue, "m.same", &[]);
                    if let Some(next) = self.lost(brain, screen, print, same) {
                        return Ok(next);
                    }
                }
                Out::Say(text) => {
                    if self.memo.flipped {
                        self.finish();
                    } else {
                        self.finish();
                        return Ok(Next::Say(text));
                    }
                }
                Out::No(text) => {
                    self.memo.private |= text == say(tongue, "m.secret", &[]);
                    self.memo.refused = true;
                    return Ok(Next::Stuck(text));
                }
                Out::Lost(_) if lang::answer_only(&part) => {
                    let text = brain.describe(&part, screen, eyes)?;
                    self.finish();
                    return Ok(Next::Say(text));
                }
                Out::Lost(text) => {
                    self.memo.unmet = true;
                    if let Some(next) = self.lost(brain, screen, print, text) {
                        self.memo.refused = matches!(next, Next::Stuck(_));
                        return Ok(next);
                    }
                }
                Out::Ask(text) => return Ok(Next::Ask(text)),
                Out::Missing(want) => {
                    let now = Instant::now();
                    let until = *self.memo.awaited.get_or_insert(now + self.patience);
                    let left = until.saturating_duration_since(now);
                    let gone = self.patience.saturating_sub(left);
                    let wait = if self.steps == 0 {
                        self.patience
                    } else {
                        self.memo.coming.wait(self.patience)
                    };
                    if gone < wait {
                        return Ok(Next::Await(wait - gone));
                    }
                    // Asking where a thing is changes nothing: with no act to
                    // follow it, a thing that is not there is only said so.
                    // One said to be somewhere is looked for there.
                    let placed = self.steps > 0 || refer::home(&lang::plain(&part)).is_some();
                    let asks = lang::read(&part)
                        .is_some_and(|r| r.kind == "where" || r.kind == "show" && !placed);
                    if asks && self.texts(false).len() == 1 {
                        if !left.is_zero() {
                            return Ok(Next::Await(left));
                        }
                        let missing = say(tongue, "m.missing", &[("x", &want.said)]);
                        return Ok(Next::Stuck(missing));
                    }
                    if let Some(next) = self.seek(&want, screen, eyes, print) {
                        return Ok(next);
                    }
                    // Nowhere else to look, and it may still appear.
                    if !left.is_zero() {
                        return Ok(Next::Await(left));
                    }
                    if asked {
                        return Ok(Next::Look);
                    }
                    // Looked everywhere a rule knows; the model sees the controls once.
                    let missing = say(tongue, "m.missing", &[("x", &want.said)]);
                    let why = match brain.guess(&part, screen, eyes, tongue) {
                        Ok(Pick::One(Thought::Act(plan))) if !self.tried(&plan.acts, print) => {
                            return Ok(self.take(plan, print, true, None, false));
                        }
                        Ok(Pick::Twins(plans)) => {
                            match plans.into_iter().find(|p| !self.tried(&p.acts, print)) {
                                Some(plan) => {
                                    return Ok(self.take(plan, print, true, None, false))
                                }
                                None => missing,
                            }
                        }
                        Ok(Pick::Which(text)) => return Ok(Next::Ask(text)),
                        // No model: the honest end, with what came nearest.
                        Ok(Pick::One(Thought::Ask(text))) => format!("{missing} {text}"),
                        Ok(_) => missing,
                        Err(e) => format!("{missing} {e}"),
                    };
                    // It may be in another place altogether.
                    let why = say(self.memo.tongue, "m.stuck", &[("x", &why)]);
                    if let Some(next) = self.lost(brain, screen, print, why) {
                        return Ok(next);
                    }
                }
                Out::Unknown { question } if question || lang::answer_only(&part) => {
                    if asked {
                        return Ok(Next::Look);
                    }
                    let text = brain.describe(&part, screen, eyes)?;
                    self.finish();
                    return Ok(Next::Say(text));
                }
                Out::Unknown { .. } => {
                    if asked {
                        return Ok(Next::Look);
                    }
                    // Long work: no rule reads it, so Zen writes the parts. With
                    // no model ready the step below says so. A choice of one thing
                    // on screen ("the other one") is no work to plan.
                    let choice = lang::read(&part).is_some_and(|r| r.kind == "pick");
                    if !self.memo.planned && !choice {
                        match self.plan(brain, screen, print) {
                            Ok(Some(next)) => return Ok(next),
                            Ok(None) => continue,
                            Err(_) => {}
                        }
                    }
                    asked = true;
                    let step = brain.step(&part, &self.done_in_part(), screen, eyes)?;
                    match step {
                        Some(Some(thought)) => {
                            let plans = match thought {
                                Pick::One(Thought::Act(plan)) => vec![plan],
                                Pick::Twins(plans) => plans,
                                Pick::Which(text) => return Ok(Next::Ask(text)),
                                _ => Vec::new(),
                            };
                            let Some(plan) = plans.into_iter().find(|p| !self.tried(&p.acts, print))
                            else {
                                return Ok(Next::Stuck(say(tongue, "m.same", &[])));
                            };
                            if !self.memo.chosen.insert(key(&plan.acts)) {
                                self.finish();
                                asked = false;
                                continue;
                            }
                            self.memo.looked.insert(plan.why.clone());
                            return Ok(self.take(plan, print, false, None, false));
                        }
                        // Reached.
                        Some(None) => self.finish(),
                        // Nothing to press; whether it is done shows on the screen.
                        None if self.memo.planned => self.memo.over = true,
                        None => return Ok(self.stuck(say(tongue, "m.missing", &[("x", &part)]))),
                    }
                }
            }
        }
    }

    /// The steps already taken toward the present part, for a model.
    fn done_in_part(&self) -> Vec<String> {
        let mut done: Vec<String> = self.memo.looked.iter().cloned().collect();
        done.sort();
        done
    }

    /// Where else a named control might be: further down a list, behind
    /// "load more", in a closed menu, on another tab.
    fn seek(
        &mut self,
        want: &Name,
        screen: &Screen,
        eyes: &mut dyn Eyes,
        print: u64,
    ) -> Option<Next> {
        // A command in a closed menu is run from here.
        let closed = eyes.menu().unwrap_or_default();
        if let [e] = find::matches(want, &closed).as_slice() {
            let plan = self.look_plan(screen, vec![Act::Press { element: e.id }], &e.name);
            if !self.tried(&plan.acts, print) {
                return Some(self.take(plan, print, true, None, false));
            }
        }
        let usable = || screen.elements.iter().filter(find::usable);
        let more = usable()
            .filter(|e| lang::meanings(&find::label(&e.name)).contains(&"more"))
            .map(|e| (vec![Act::Press { element: e.id }], e.name.clone()))
            .next();
        if let Some((acts, name)) = more {
            let plan = self.look_plan(screen, acts, &name);
            if !self.tried(&plan.acts, print) {
                return Some(self.take(plan, print, false, None, true));
            }
        }
        if let Some(window) = &screen.window {
            let (x, y) = window.rect.center();
            let scroll = |lines| {
                vec![Act::Scroll {
                    x,
                    y,
                    lines,
                    across: 0,
                }]
            };
            // Down; and where there is nowhere else to look, once that is
            // done, back up.
            let mut acts = scroll(-5);
            if self.tried(&acts, print) && !usable().any(place) {
                acts = scroll(5);
            }
            if self.memo.scrolls < SCROLLS && !self.tried(&acts, print) {
                self.memo.scrolls += 1;
                let plan = self.look_plan(screen, acts, "scroll");
                return Some(self.take(plan, print, false, None, true));
            }
        }
        let places = usable()
            .filter(|e| e.role == Role::Tab && !e.focused)
            .chain(usable().filter(|e| menu(e)));
        for e in places {
            let acts = vec![Act::Press { element: e.id }];
            if self.memo.looked.contains(&e.name) || self.tried(&acts, print) {
                continue;
            }
            self.memo.looked.insert(e.name.clone());
            let plan = self.look_plan(screen, acts, &e.name);
            return Some(self.take(plan, print, false, None, true));
        }
        None
    }

    fn look_plan(&self, screen: &Screen, acts: Vec<Act>, name: &str) -> Plan {
        Plan {
            acts,
            target: rules::place(screen),
            terminal: None,
            why: format!("Look in \"{name}\"."),
            source: Source::Rule,
        }
    }
}

/// A menu, or what opens one.
fn menu(e: &crate::Element) -> bool {
    e.role == Role::Menu || lang::meanings(&find::label(&e.name)).contains(&"menu")
}

/// Somewhere else to look: a tab or a menu.
fn place(e: &crate::Element) -> bool {
    e.role == Role::Tab && !e.focused || menu(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_may_still_be_loading_is_waited_for() {
        let patience = Duration::from_millis(400);
        let wait = |act: Act| Coming::from(&[act]).wait(patience);
        let open = |target: &str| {
            wait(Act::Open {
                target: target.into(),
            })
        };
        assert_eq!(wait(Act::Focus { window: 1 }), Duration::ZERO);
        assert_eq!(open("Notes"), patience / 4);
        assert_eq!(open("https://example.com"), patience);
        assert_eq!(wait(Act::Press { element: 1 }), patience);
        assert_eq!(Coming::default().wait(patience), Duration::ZERO);
    }

    #[test]
    fn only_a_step_that_ran_settles_a_miss() {
        let mut goal = Goal::new("press 7");
        goal.missed();
        goal.finish();
        goal.answer("");
        assert!(goal.memo.unmet);
        goal.answer("press 8");
        assert!(!goal.memo.unmet);
    }

    #[test]
    fn an_agent_waiting_out_a_limit_has_not_finished() {
        let mut agent = Terminal {
            element: 7,
            tty: None,
            cwd: None,
            program: "claude".into(),
            agent: true,
            state: State::Waiting,
            since: 0,
            question: None,
            limit: Some(crate::Limit { until: Some(2_000) }),
            tail: "quota limit reached".into(),
            own: false,
        };
        let mut goal = Goal::new("wait for claude");
        goal.wait = Some(Wait::Terminal {
            terminal: 7,
            name: "claude".into(),
        });
        assert!(!goal.woke(std::slice::from_ref(&agent), &[], 0));
        agent.state = State::Idle;
        assert!(goal.woke(&[agent], &[], 0));
    }

    fn running(element: u64, state: State, tail: &str) -> Terminal {
        Terminal {
            element,
            tty: None,
            cwd: None,
            program: "cargo".into(),
            agent: false,
            state,
            since: 0,
            question: None,
            limit: None,
            tail: tail.into(),
            own: false,
        }
    }

    /// A goal gone to sleep on terminal 7 while it showed `shown`.
    fn asleep(shown: Terminal) -> Goal {
        let mut screen = crate::brain::desk::screen("Files", Vec::new());
        screen.terminals = vec![shown];
        let mut goal = Goal::new("wait for cargo");
        let wait = Wait::Terminal {
            terminal: 7,
            name: "cargo".into(),
        };
        goal.sleep(wait, &screen);
        goal
    }

    #[test]
    fn a_goal_wakes_only_when_its_own_terminal_has_done_something() {
        let other = running(8, State::Idle, "done");
        let same = running(7, State::Idle, "$ ");
        let mut goal = asleep(same.clone());
        assert!(!goal.woke(&[same.clone(), other.clone()], &[], 0));
        assert!(goal.woke(&[running(7, State::Idle, "ok\n$ ")], &[], 0));
        assert_eq!(goal.wait, None);
        assert!(!goal.woke(&[], &[], 0), "it wakes once");
        assert!(asleep(same.clone()).woke(&[other], &[], 0), "it is gone");
        // Seen at work, it has run even when it leaves the screen as it was.
        let mut goal = asleep(same.clone());
        assert!(!goal.woke(&[running(7, State::Working, "$ ")], &[], 0));
        assert!(goal.woke(std::slice::from_ref(&same), &[], 0));
        assert!(asleep(running(7, State::Working, "$ ")).woke(&[same], &[], 0));
    }

    #[test]
    fn a_goal_wakes_at_its_time_or_when_its_window_shows() {
        let mut goal = Goal::new("wait");
        goal.wait = Some(Wait::Time { at: 100 });
        assert!(!goal.woke(&[], &[], 99));
        assert!(goal.woke(&[], &[], 100));
        let window = |app, title| crate::brain::desk::window(2, app, title);
        for (app, title, woke) in [
            ("x", "Setup", false),
            ("Installer-GUI", "Setup", true),
            ("x", "The INSTALLER", true),
        ] {
            goal.wait = Some(Wait::Window {
                name: "installer".into(),
            });
            assert_eq!(
                goal.woke(&[], &[window(app, title)], 0),
                woke,
                "{app} {title}"
            );
            assert_eq!(goal.wait.is_none(), woke);
        }
    }

    #[test]
    fn after_a_restart_a_held_step_and_work_in_hand_wait_again() {
        let mut goal = Goal::new("press 7");
        goal.state = Status::Held;
        goal.step = Some(3);
        goal.resume();
        assert_eq!((goal.state, goal.step), (Status::Waiting, None));
        goal.state = Status::Working;
        goal.resume();
        assert_eq!(goal.state, Status::Waiting);
        goal.state = Status::Done;
        goal.resume();
        assert_eq!(goal.state, Status::Done);
    }

    #[test]
    fn a_stored_goal_is_the_persons_only_when_it_says_so() {
        let mut value = serde_json::to_value(Goal::new("press 7")).unwrap();
        for (by, is) in [
            (serde_json::json!({"caller": "person"}), Caller::Person),
            (serde_json::json!({}), Caller::Agent { name: "".into() }),
            (
                serde_json::json!({"caller": "Person", "name": "mcp"}),
                Caller::Agent { name: "mcp".into() },
            ),
        ] {
            value["by"] = by;
            let goal: Goal = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(goal.by, is);
        }
        assert_eq!(Goal::new("press 7").view().get("memo"), None);
    }
}
