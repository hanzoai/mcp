//! One request carried through: a step, a new look, the next step, until it is
//! done or stuck. At most twenty steps, a step that failed is never taken
//! again, and what is not showing is looked for before giving up.

use super::find::{self, Name};
use super::lang::{self, say};
use super::rules::{self, Out};
use super::{Brain, Eyes, Plan, Screen, Thought};
use crate::{Act, Role, Source};
use anyhow::Result;
use std::collections::{HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::time::{Duration, Instant};

/// Steps one request may take.
pub const STEPS: usize = 20;
/// Times a list is scrolled for one part before looking elsewhere.
const SCROLLS: usize = 5;

/// What the caller does now.
#[derive(Debug)]
pub enum Next {
    /// Run it, look again, ask for the next.
    Act(Plan),
    /// Tell the person, look again, ask for the next.
    Say(String),
    /// The person has to choose; give the answer to `Goal::answer`.
    Ask(String),
    /// Nothing to do on this look; look again.
    Look,
    /// What is named is not there yet; look again when the screen changes,
    /// at the latest after this long.
    Await(Duration),
    Done(String),
    Stuck(String),
}

#[derive(Debug)]
struct Last {
    key: String,
    print: u64,
    /// The part is over once the screen has taken the act.
    finishes: bool,
    then: Option<String>,
    /// Looking around: no change means it led nowhere.
    looking: bool,
}

#[derive(Debug, Default)]
pub struct Goal {
    parts: VecDeque<String>,
    done: Vec<String>,
    failed: HashSet<String>,
    /// Places already looked in for the present part.
    looked: HashSet<String>,
    scrolls: usize,
    steps: usize,
    last: Option<Last>,
    /// What a model has had done for the present part. Its result is on the
    /// screen, so the same again adds nothing.
    chosen: HashSet<String>,
    /// A switch was just flipped for the present part.
    flipped: bool,
    tongue: usize,
    /// How long a named control may take to appear.
    pub patience: Duration,
    /// When the wait for the present part's control ends.
    awaited: Option<Instant>,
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

fn key(acts: &[Act]) -> String {
    format!("{acts:?}")
}

impl Goal {
    pub fn new(request: &str) -> Goal {
        Goal {
            parts: lang::split(request).into(),
            tongue: lang::guess(request),
            ..Goal::default()
        }
    }

    /// Steps taken so far.
    pub fn steps(&self) -> usize {
        self.steps
    }

    /// The person's reply to a question.
    pub fn answer(&mut self, text: &str) {
        match self.parts.front_mut() {
            Some(part) => *part = text.to_string(),
            None => self.parts.push_back(text.to_string()),
        }
    }

    fn finish(&mut self) {
        if let Some(part) = self.parts.pop_front() {
            self.done.push(part);
        }
        self.looked.clear();
        self.chosen.clear();
        self.scrolls = 0;
        self.flipped = false;
        self.awaited = None;
    }

    fn stuck(&self, why: String) -> Next {
        Next::Stuck(say(self.tongue, "m.stuck", &[("x", &why)]))
    }

    fn take(
        &mut self,
        plan: Plan,
        print: u64,
        finishes: bool,
        then: Option<String>,
        looking: bool,
    ) -> Next {
        if self.steps >= STEPS {
            return Next::Stuck(say(self.tongue, "m.steps", &[("n", &STEPS.to_string())]));
        }
        self.steps += 1;
        self.last = Some(Last {
            key: key(&plan.acts),
            print,
            finishes,
            then,
            looking,
        });
        Next::Act(plan)
    }

    /// Whether the act just taken was all there was to do, so another look
    /// could only say so.
    pub fn spent(&self) -> bool {
        let done = |l: &Last| l.finishes && l.then.is_none();
        self.parts.len() == 1 && self.last.as_ref().is_some_and(done)
    }

    /// Looks at what the last step did.
    fn check(&mut self, print: u64) {
        let Some(last) = self.last.take() else {
            return;
        };
        let same = last.print == print;
        if same && (last.looking || !last.finishes) {
            self.failed.insert(last.key);
        } else if let Some(then) = last.then {
            match self.parts.front_mut() {
                Some(part) => *part = then,
                None => self.parts.push_back(then),
            }
        } else if last.finishes {
            self.finish();
        }
    }

    /// The next step, from the screen as it is now.
    pub fn next(&mut self, brain: &Brain, screen: &Screen, eyes: &mut dyn Eyes) -> Result<Next> {
        let print = fingerprint(screen, eyes);
        self.check(print);
        let mut asked = false;
        loop {
            let Some(part) = self.parts.front().cloned() else {
                return Ok(Next::Done(say(
                    self.tongue,
                    "m.done",
                    &[("x", &self.done.join("; "))],
                )));
            };
            let (out, tongue, switch) = brain.decide(&part, screen, eyes);
            self.tongue = tongue;
            match out {
                Out::Act { plan, then } => {
                    if self.failed.contains(&key(&plan.acts)) {
                        return Ok(Next::Stuck(say(tongue, "m.same", &[])));
                    }
                    // A switch is done when it reads as asked, not when it was
                    // pressed.
                    self.flipped |= switch;
                    let finishes = !switch && then.is_none();
                    let looking = then.is_some();
                    return Ok(self.take(plan, print, finishes, then, looking));
                }
                Out::Say(text) => {
                    let flipped = self.flipped;
                    self.finish();
                    if !flipped {
                        return Ok(Next::Say(text));
                    }
                }
                Out::No(text) => return Ok(Next::Stuck(text)),
                Out::Ask(text) => return Ok(Next::Ask(text)),
                Out::Missing(want) => {
                    let now = Instant::now();
                    let until = *self.awaited.get_or_insert(now + self.patience);
                    if now < until {
                        return Ok(Next::Await(until - now));
                    }
                    if let Some(next) = self.seek(&want, screen, eyes, print) {
                        return Ok(next);
                    }
                    if asked {
                        return Ok(Next::Look);
                    }
                    // Looked everywhere a rule knows; the model sees the controls once.
                    let missing = say(tongue, "m.missing", &[("x", &want.said)]);
                    return Ok(match brain.guess(&part, screen, eyes, tongue) {
                        Ok(Thought::Act(plan)) if !self.failed.contains(&key(&plan.acts)) => {
                            self.take(plan, print, true, None, false)
                        }
                        // No model: the honest end, with what came nearest.
                        Ok(Thought::Ask(text)) => self.stuck(format!("{missing} {text}")),
                        Ok(_) => self.stuck(missing),
                        Err(e) => self.stuck(format!("{missing} {e}")),
                    });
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
                    asked = true;
                    match brain.step(&part, &self.done_in_part(), screen)? {
                        Some(Some(plan)) => {
                            if self.failed.contains(&key(&plan.acts)) {
                                return Ok(Next::Stuck(say(tongue, "m.same", &[])));
                            }
                            if !self.chosen.insert(key(&plan.acts)) {
                                self.finish();
                                asked = false;
                                continue;
                            }
                            self.looked.insert(plan.why.clone());
                            return Ok(self.take(plan, print, false, None, false));
                        }
                        // Reached.
                        Some(None) => self.finish(),
                        None => return Ok(self.stuck(say(tongue, "m.missing", &[("x", &part)]))),
                    }
                }
            }
        }
    }

    /// The steps already taken toward the present part, for a model.
    fn done_in_part(&self) -> Vec<String> {
        let mut done: Vec<String> = self.looked.iter().cloned().collect();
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
            if !self.failed.contains(&key(&plan.acts)) {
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
            if !self.failed.contains(&key(&plan.acts)) {
                return Some(self.take(plan, print, false, None, true));
            }
        }
        if let Some(window) = &screen.window {
            let (x, y) = window.rect.center();
            let acts = vec![Act::Scroll {
                x,
                y,
                lines: -5,
                across: 0,
            }];
            if self.scrolls < SCROLLS && !self.failed.contains(&key(&acts)) {
                self.scrolls += 1;
                let plan = self.look_plan(screen, acts, "scroll");
                return Some(self.take(plan, print, false, None, true));
            }
        }
        let places = usable()
            .filter(|e| e.role == Role::Tab && !e.focused)
            .chain(usable().filter(|e| {
                e.role == Role::Menu || lang::meanings(&find::label(&e.name)).contains(&"menu")
            }));
        for e in places {
            let acts = vec![Act::Press { element: e.id }];
            if self.looked.contains(&e.name) || self.failed.contains(&key(&acts)) {
                continue;
            }
            self.looked.insert(e.name.clone());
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
