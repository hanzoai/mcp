//! What the pilot's thread does: plan, check, act, verify.

use super::act::DEEP;
use super::{lock, Command, Pace, Parts, Pending, Shared};
use crate::apps;
use crate::ask::{Answer, Ask, Question, Reply};
use crate::brain::{Eyes, Goal, Next, Plan, Screen, STEPS};
use crate::guard::{self, Context, Grant, Kind, Prompt};
use crate::{Act, Caller, Element, Event, Mode, Native, Rect, Risk, Role, Step, Terminal, Verdict};
use anyhow::Result;
use hanzo_computer::Shot;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Acts one request may send.
const ACTS: usize = 20;
/// Steps one terminal may be given in a minute.
const PER_MINUTE: usize = 6;
/// Refusals remembered.
const REFUSALS: usize = 200;

/// A step on its way, or waiting.
pub(super) struct Job {
    pub(super) step: Step,
    /// The request as the person put it; empty for standing work.
    pub(super) asked: String,
    /// The request this step is part of; empty for standing work.
    pub(super) goal: Goal,
    /// Acts the request has used.
    pub(super) used: usize,
    /// Acts of this step already sent.
    pub(super) done: usize,
    pub(super) once: bool,
    /// What a step that worked is reported as.
    pub(super) detail: &'static str,
    /// Who wants it.
    pub(super) by: Caller,
    /// The mode it was started or allowed in; lowering the mode ends it.
    pub(super) mode: Mode,
    /// What "always" would allow.
    pub(super) grant: Option<Grant>,
    pub(super) epoch: u64,
    /// Input newer than this is the person taking over.
    pub(super) since: Instant,
    pub(super) seen: Seen,
}

/// What was there when the step was chosen.
#[derive(Clone, Default)]
pub(super) struct Seen {
    pub(super) terminal: Option<Terminal>,
    /// The application the step lands in.
    pub(super) app: String,
    pub(super) window: Option<u64>,
    pub(super) elements: Vec<Element>,
}

pub(super) enum End {
    /// It worked: the request it was part of, and what to report.
    Done(Goal, &'static str),
    Failed(String),
    /// The person is using the computer.
    Yield(Box<Job>),
    /// Stopped; nothing more is said or sent.
    Stopped,
}

/// What the brain may look at beyond the controls.
struct Sight<'a> {
    native: &'a mut dyn Native,
    rect: Option<Rect>,
}

impl Eyes for Sight<'_> {
    fn shot(&mut self) -> Result<Shot> {
        self.native.shot(self.rect)
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        self.native.pointer().ok()
    }
}

pub(super) struct Core {
    pub(super) parts: Parts,
    pub(super) shared: Arc<Shared>,
    pub(super) pace: Pace,
    /// Where held steps are put before the person.
    ask: Option<Arc<dyn Ask>>,
    /// Where their answers come back.
    back: Sender<Command>,
    next: u64,
    held: HashMap<u64, Job>,
    /// Autopilot's jobs waiting for a quiet spell.
    pub(super) waiting: VecDeque<Job>,
    refused: Vec<String>,
    grants: Vec<Grant>,
    /// Steps that did not work.
    failed: HashSet<String>,
    rates: HashMap<u64, VecDeque<Instant>>,
    /// Questions already dealt with, per terminal.
    pub(super) handled: HashMap<u64, String>,
    pub(super) shown: Vec<Terminal>,
    pub(super) complaint: Option<String>,
    pub(super) retry: Instant,
}

/// The question without the cursor, so moving it does not look like a new one.
/// Only the mark before a numbered choice is the cursor; anywhere else the same
/// character is part of what is being asked.
pub(super) fn same(question: &Option<String>) -> String {
    let mut out = String::new();
    for line in question.as_deref().unwrap_or("").lines() {
        let line = line.trim_start_matches([' ', '│', '┃', '║']);
        let line = match line.strip_prefix(['❯', '›', '>']) {
            Some(rest) if rest.trim_start().starts_with(|c: char| c.is_ascii_digit()) => rest,
            _ => line,
        };
        out.extend(line.chars().filter(|c| !c.is_whitespace()));
        out.push('\n');
    }
    out
}

fn key(step: &Step, question: &Option<String>) -> String {
    format!("{:?} {:?} {}", step.terminal, step.acts, same(question))
}

/// The answer a step gives a waiting terminal, in one word where it has one.
fn said(step: &Step, terminal: &Terminal) -> Option<String> {
    let prompt: Prompt = guard::question(terminal.question.as_deref()?);
    if let Some(Act::Type { text }) = step.acts.iter().find(|a| matches!(a, Act::Type { .. })) {
        // Only a yes or a no is worth remembering; anything else is typed text.
        return match text.as_str() {
            "y" | "yes" => Some("yes".into()),
            "n" | "no" => Some("no".into()),
            _ => None,
        };
    }
    let chords: Vec<&[String]> = step
        .acts
        .iter()
        .filter_map(|a| {
            if let Act::Keys { chord } = a {
                Some(chord.as_slice())
            } else {
                None
            }
        })
        .collect();
    let Kind::Menu(choices) = prompt.kind else {
        return None;
    };
    if chords.iter().any(|c| c == &["escape"]) {
        return Some("no".into());
    }
    let mut at = choices.iter().position(|c| c.cursor)?;
    for chord in chords {
        match chord.first().map(String::as_str) {
            Some("down") => at += 1,
            Some("up") => at = at.saturating_sub(1),
            _ => {}
        }
    }
    let label = &choices.get(at)?.label;
    Some(if guard::declines(label) {
        "no".into()
    } else if guard::once(label) {
        "yes".into()
    } else {
        "always".into()
    })
}

impl Core {
    pub(super) fn new(
        parts: Parts,
        shared: Arc<Shared>,
        pace: Pace,
        ask: Option<Arc<dyn Ask>>,
        back: Sender<Command>,
    ) -> Core {
        let Parts {
            native,
            watch,
            store,
            brain,
            apps,
        } = parts;
        let parts = Parts {
            native: Box::new(super::view::View::new(native)),
            watch,
            store,
            brain,
            apps,
        };
        let mut core = Core {
            parts,
            shared,
            pace,
            ask,
            back,
            next: 0,
            held: HashMap::new(),
            waiting: VecDeque::new(),
            refused: Vec::new(),
            grants: Vec::new(),
            failed: HashSet::new(),
            rates: HashMap::new(),
            handled: HashMap::new(),
            shown: Vec::new(),
            complaint: None,
            retry: Instant::now(),
        };
        match core.parts.store.get("mode") {
            Ok(Some(mode)) => {
                // Anything unreadable there leaves Manual.
                lock(&core.shared.state).mode = serde_json::from_str(&mode).unwrap_or_default();
            }
            Ok(None) => {}
            Err(e) => core.pause(format!("the settings could not be read: {e}")),
        }
        core
    }

    /// Refuses what is still held, as the seat moves on.
    pub(super) fn quit(&mut self) {
        let held: Vec<u64> = self.held.keys().copied().collect();
        for step in held {
            self.emit(Event::Ran {
                step,
                ok: false,
                detail: "the seat moved to another program".into(),
                ms: 0,
            });
        }
        self.held.clear();
        lock(&self.shared.state).pending.clear();
    }

    pub(super) fn mode(&self) -> Mode {
        lock(&self.shared.state).mode
    }

    pub(super) fn live(&self, epoch: u64) -> bool {
        self.shared.epoch.load(Ordering::SeqCst) == epoch
    }

    /// Records an event and tells whoever listens.
    fn emit(&mut self, event: Event) {
        if let Err(e) = self.parts.store.log(&event) {
            self.shared.publish(&Event::Paused {
                reason: format!("the history could not be written: {e}"),
            });
        }
        self.shared.publish(&event);
    }

    fn reply(&mut self, text: impl Into<String>) {
        self.emit(Event::Reply { text: text.into() });
    }

    pub(super) fn pause(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        lock(&self.shared.state).paused = Some(reason.clone());
        self.emit(Event::Paused { reason });
    }

    pub(super) fn cloud(&mut self, on: bool) {
        self.parts.brain.set_cloud(on);
    }

    pub(super) fn moded(&mut self, mode: Mode) {
        if let Err(e) = self.parts.store.log(&Event::Mode { mode }) {
            self.pause(format!("the history could not be written: {e}"));
        }
        let kept = serde_json::to_string(&mode)
            .map_err(anyhow::Error::from)
            .and_then(|m| self.parts.store.set("mode", &m));
        if let Err(e) = kept {
            self.pause(format!("the mode could not be saved: {e}"));
        }
        // What waited on Autopilot waits on the person now, and the other way
        // round a question is looked at afresh.
        self.waiting.clear();
        self.handled.clear();
    }

    pub(super) fn stopped(&mut self) {
        self.held.clear();
        self.waiting.clear();
        self.handled.clear();
        self.moded(Mode::Manual);
    }

    pub(super) fn forget(&mut self, grant: &Grant) {
        self.grants.retain(|g| g != grant);
        lock(&self.shared.state).grants.clone_from(&self.grants);
    }

    pub(super) fn scan(&mut self) -> Result<Vec<Terminal>> {
        let terminals = self.parts.watch.scan(self.parts.native.as_mut())?;
        if terminals != self.shown {
            self.shown.clone_from(&terminals);
            lock(&self.shared.state).terminals.clone_from(&terminals);
            self.emit(Event::Terminals {
                terminals: terminals.clone(),
            });
        }
        Ok(terminals)
    }

    fn look(&mut self) -> Result<Screen> {
        let terminals = self.scan()?;
        let native = &mut self.parts.native;
        let windows = native.windows()?;
        // A window without readable controls still has rules that apply.
        let (mut window, elements) = match native.look(None) {
            Ok(tree) => (Some(tree.window), tree.elements),
            Err(_) => (windows.iter().find(|w| w.focused).cloned(), Vec::new()),
        };
        // A picture covers only what is on the display, so that is what a point
        // in it is measured against.
        if let Some(window) = &mut window {
            let (w, h) = native.screen()?;
            let r = window.rect;
            let (x, y) = (r.x.clamp(0, w), r.y.clamp(0, h));
            window.rect = Rect {
                x,
                y,
                w: (r.x + r.w).clamp(0, w) - x,
                h: (r.y + r.h).clamp(0, h) - y,
            };
        }
        Ok(Screen {
            window,
            windows,
            elements,
            terminals,
        })
    }

    /// What `guard` needs to judge `step` as things are now.
    pub(super) fn context(
        &mut self,
        terminal: Option<&Terminal>,
        asked: &str,
        once: bool,
        by: &Caller,
    ) -> Result<Context> {
        let native = &mut self.parts.native;
        let windows = native.windows()?;
        let mut context = Context {
            // Only the person's own words say what they meant.
            asked: if *by == Caller::Person {
                asked.to_string()
            } else {
                String::new()
            },
            by: by.clone(),
            refused: self.refused.clone(),
            grants: self.grants.clone(),
            apps: self.parts.apps.iter().map(|a| a.id.clone()).collect(),
            own: std::process::id(),
            once,
            home: std::env::var("HOME").ok(),
            ..Context::default()
        };
        if let Some(t) = terminal {
            context.elements = native.terminals()?;
            let window = context
                .elements
                .iter()
                .find(|e| e.id == t.element)
                .map(|e| e.window);
            context.window = windows.into_iter().find(|w| Some(w.id) == window);
            context.screen = native.text(t.element, DEEP)?;
            context.terminal = Some(t.clone());
        } else {
            match native.look(None) {
                Ok(tree) => {
                    context.window = Some(tree.window);
                    context.elements = tree.elements;
                }
                Err(_) => context.window = windows.into_iter().find(|w| w.focused),
            }
        }
        Ok(context)
    }

    pub(super) fn ask(&mut self, by: Caller, text: &str, at: Instant, epoch: u64) {
        if !self.live(epoch) {
            return;
        }
        lock(&self.shared.state).paused = None;
        self.failed.clear();
        self.request(Goal::new(text), text.to_string(), by, 0, at, epoch);
    }

    /// Carries a request on, a step at a time on a new look, until it is done,
    /// stuck or has to wait. Every request from every caller comes here, so
    /// there is one way from a person's words to a model.
    pub(super) fn request(
        &mut self,
        mut goal: Goal,
        asked: String,
        by: Caller,
        mut used: usize,
        since: Instant,
        epoch: u64,
    ) {
        // A look that finds nothing to do counts too, so this always ends.
        for _ in 0..2 * STEPS {
            if !self.live(epoch) {
                return;
            }
            let screen = match self.look() {
                Ok(screen) => screen,
                Err(e) => return self.reply(format!("The screen could not be read: {e}")),
            };
            let next = {
                let Parts { brain, native, .. } = &mut self.parts;
                let rect = screen.window.as_ref().map(|w| w.rect);
                let mut sight = Sight {
                    native: native.as_mut(),
                    rect,
                };
                goal.next(brain, &screen, &mut sight)
            };
            let plan = match next {
                Ok(Next::Act(plan)) => plan,
                Ok(Next::Say(text)) => {
                    self.reply(text);
                    continue;
                }
                Ok(Next::Look) => continue,
                Ok(Next::Done(_)) => return,
                Ok(Next::Ask(text) | Next::Stuck(text)) => return self.reply(text),
                Err(e) => return self.reply(e.to_string()),
            };
            if !self.live(epoch) {
                return;
            }
            used += plan.acts.len();
            if used > ACTS {
                return self.reply(format!(
                    "That needs more than {ACTS} acts; nothing more was done."
                ));
            }
            let job = self.job(plan, &screen, asked.clone(), since, epoch);
            let job = Job {
                by: by.clone(),
                goal,
                used,
                ..job
            };
            match self.put(job) {
                Some(on) => goal = on,
                None => return,
            }
        }
        self.reply("That did not get anywhere; nothing more was done.");
    }

    pub(super) fn job(
        &mut self,
        mut plan: Plan,
        screen: &Screen,
        asked: String,
        since: Instant,
        epoch: u64,
    ) -> Job {
        // Keys meant for a window whose focus is a terminal are that terminal's.
        if plan.terminal.is_none()
            && plan
                .acts
                .iter()
                .any(|a| matches!(a, Act::Type { .. } | Act::Keys { .. }))
        {
            plan.terminal = screen
                .elements
                .iter()
                .find(|e| e.focused && e.role == Role::Terminal)
                .map(|e| e.id)
                .filter(|id| screen.terminals.iter().any(|t| t.element == *id));
        }
        // An application is opened under its own id, never as a bare program name.
        for act in &mut plan.acts {
            if let Act::Open { target } = act {
                if let Some(app) = apps::find(&self.parts.apps, target) {
                    target.clone_from(&app.id);
                }
            }
        }
        let terminal = plan
            .terminal
            .and_then(|id| screen.terminals.iter().find(|t| t.element == id))
            .cloned();
        self.next += 1;
        let step = Step {
            id: self.next,
            acts: plan.acts,
            target: plan.target,
            terminal: plan.terminal,
            why: plan.why,
            risk: Risk::Final,
            source: plan.source,
        };
        let app = terminal
            .as_ref()
            .and_then(|t| screen.elements.iter().find(|e| e.id == t.element))
            .map(|e| e.window)
            .and_then(|w| screen.windows.iter().find(|x| x.id == w))
            .or(screen.window.as_ref())
            .map(|w| w.app.clone())
            .unwrap_or_default();
        let seen = Seen {
            app,
            terminal,
            window: screen.window.as_ref().map(|w| w.id),
            elements: screen.elements.clone(),
        };
        Job {
            step,
            asked,
            goal: Goal::default(),
            used: 0,
            done: 0,
            once: false,
            detail: "done",
            by: Caller::Person,
            mode: self.mode(),
            grant: None,
            epoch,
            since,
            seen,
        }
    }

    /// Judges a new step, then runs, holds or refuses it. Returns the request
    /// it was part of when it ran.
    pub(super) fn put(&mut self, mut job: Job) -> Option<Goal> {
        let context = match self.context(job.seen.terminal.as_ref(), &job.asked, false, &job.by) {
            Ok(context) => context,
            Err(e) => {
                self.reply(format!("The screen could not be read: {e}"));
                return None;
            }
        };
        job.step.risk = guard::risk(&job.step, &context);
        job.grant = guard::grant(&job.step, &context);
        let verdict = guard::judge(self.mode(), &job.step, &context);
        // A second look at what is already held keeps its number, so the
        // person's answer to it is never lost to a look made meanwhile.
        if let Some(element) = job.step.terminal {
            let question = |j: &Job| j.seen.terminal.as_ref().and_then(|t| t.question.clone());
            let held = self.held.values().find(|h| {
                h.step.terminal == Some(element)
                    && h.step.acts == job.step.acts
                    && h.asked == job.asked
                    && question(h) == question(&job)
            });
            if let Some(held) = held {
                job.step.id = held.step.id;
            }
            // Whatever was held for this terminal is now judged again.
            self.drop_held(|h| h.step.terminal == Some(element));
        }
        self.emit(Event::Proposed {
            step: job.step.clone(),
            verdict: verdict.clone(),
        });
        match verdict {
            Verdict::Run => self.go(job),
            Verdict::Hold { reason } => {
                self.hold(job, reason);
                None
            }
            Verdict::Refuse { reason } => {
                self.turned_down(&job);
                self.reply(format!("Not done: {reason}."));
                None
            }
        }
    }

    fn hold(&mut self, job: Job, reason: String) {
        let pending = Pending {
            step: job.step.clone(),
            reason,
            grant: job.grant.clone(),
        };
        lock(&self.shared.state).pending.push(pending.clone());
        // Its own idle proposals are not worth a question in Manual.
        let unasked = job.asked.is_empty() && self.mode() == Mode::Manual;
        let app = job.seen.app.clone();
        let (by, epoch) = (job.by.clone(), job.epoch);
        self.held.insert(job.step.id, job);
        if !unasked {
            self.question(
                Question {
                    caller: by,
                    app,
                    pending,
                },
                epoch,
            );
        }
    }

    /// Puts a held step before the person. Where it cannot be shown, the step
    /// is refused with the reason.
    fn question(&mut self, question: Question, epoch: u64) {
        let Some(ask) = self.ask.clone() else {
            return;
        };
        let id = question.pending.step.id;
        let window = ask.window();
        // One system question at a time; the rest wait in `status`.
        if !window && self.shared.asking.swap(true, Ordering::SeqCst) {
            return;
        }
        let back = self.back.clone();
        let shared = self.shared.clone();
        let reply = Reply::new(move |answer| {
            if !window {
                shared.asking.store(false, Ordering::SeqCst);
            }
            let command = match answer {
                Answer::Silence => Command::Silence { step: id, epoch },
                _ => Command::Answer {
                    step: id,
                    allow: answer != Answer::No,
                    always: answer == Answer::Always,
                    at: Instant::now(),
                    epoch,
                },
            };
            // A pilot that has gone has nothing left to answer.
            let _ = back.send(command);
        });
        if let Err(why) = ask.ask(question, reply) {
            if !window {
                self.shared.asking.store(false, Ordering::SeqCst);
            }
            self.drop_held(|job| job.step.id == id);
            self.emit(Event::Ran {
                step: id,
                ok: false,
                detail: why.clone(),
                ms: 0,
            });
            self.reply(format!("Not done: {why}."));
        }
    }

    /// Nobody answered: the step goes, and nothing is learned from it.
    pub(super) fn silence(&mut self, id: u64, epoch: u64) {
        if !self.live(epoch) || !self.held.contains_key(&id) {
            return;
        }
        self.drop_held(|job| job.step.id == id);
        self.emit(Event::Ran {
            step: id,
            ok: false,
            detail: "nobody answered".into(),
            ms: 0,
        });
    }

    pub(super) fn drop_held(&mut self, gone: impl Fn(&Job) -> bool) {
        let ids: Vec<u64> = self
            .held
            .iter()
            .filter(|(_, j)| gone(j))
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            self.held.remove(id);
        }
        if !ids.is_empty() {
            lock(&self.shared.state)
                .pending
                .retain(|p| !ids.contains(&p.step.id));
        }
    }

    /// Remembers what was turned down, so no other terminal is asked for it.
    fn turned_down(&mut self, job: &Job) {
        let Some(terminal) = &job.seen.terminal else {
            return;
        };
        let mut what: Vec<String> = job
            .step
            .acts
            .iter()
            .filter_map(|a| {
                if let Act::Type { text } = a {
                    Some(text.clone())
                } else {
                    None
                }
            })
            .collect();
        if let Some(q) = &terminal.question {
            what = guard::question(q).commands.unwrap_or_default();
        }
        self.refused.extend(what);
        let extra = self.refused.len().saturating_sub(REFUSALS);
        self.refused.drain(..extra);
    }

    fn learn(&mut self, terminal: &Terminal, answer: &str) {
        let Some(question) = &terminal.question else {
            return;
        };
        let cwd = terminal.cwd.as_deref().unwrap_or("");
        if let Err(e) = self
            .parts
            .store
            .learn(question, &terminal.program, cwd, answer, true)
        {
            self.pause(format!("the answer could not be remembered: {e}"));
        }
    }

    pub(super) fn answer(&mut self, id: u64, allow: bool, always: bool, at: Instant, epoch: u64) {
        if !self.live(epoch) {
            return;
        }
        let Some(mut job) = self.held.remove(&id) else {
            return self.reply("That step is no longer waiting.");
        };
        lock(&self.shared.state).pending.retain(|p| p.step.id != id);
        lock(&self.shared.state).paused = None;
        if !allow {
            self.turned_down(&job);
            if let Some(t) = job.seen.terminal.clone() {
                self.learn(&t, "no");
            }
            return self.emit(Event::Ran {
                step: id,
                ok: false,
                detail: "you turned it down".into(),
                ms: 0,
            });
        }
        if let Some(grant) = job
            .grant
            .clone()
            .filter(|g| always && !self.grants.contains(g))
        {
            self.grants.push(grant);
            lock(&self.shared.state).grants.clone_from(&self.grants);
        }
        job.once = true;
        job.mode = self.mode();
        job.since = at;
        job.epoch = epoch;
        let taught = job
            .seen
            .terminal
            .clone()
            .and_then(|t| said(&job.step, &t).map(|a| (t, a)));
        let (asked, used, by) = (job.asked.clone(), job.used, job.by.clone());
        if let Some(goal) = self.go(job) {
            if let Some((terminal, answer)) = taught {
                self.learn(&terminal, &answer);
            }
            if !asked.is_empty() {
                self.request(goal, asked, by, used, at, epoch);
            }
        }
    }

    /// Runs a job to its end. Returns the request it was part of when it worked.
    pub(super) fn go(&mut self, job: Job) -> Option<Goal> {
        let question = job.seen.terminal.as_ref().and_then(|t| t.question.clone());
        let id = job.step.id;
        let tried = key(&job.step, &question);
        if self.failed.contains(&tried) {
            self.reply("That did not work before; not doing it again.");
            return None;
        }
        if let Some(element) = job.step.terminal {
            let times = self.rates.entry(element).or_default();
            times.retain(|t| t.elapsed() < Duration::from_secs(60));
            if times.len() >= PER_MINUTE {
                self.pause(format!(
                    "too many steps in one minute for {}",
                    job.step.target
                ));
                return None;
            }
            times.push_back(Instant::now());
        }
        let start = Instant::now();
        let end = self.run(job);
        let ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        match end {
            End::Done(goal, detail) => {
                self.emit(Event::Ran {
                    step: id,
                    ok: true,
                    detail: detail.into(),
                    ms,
                });
                Some(goal)
            }
            End::Failed(detail) => {
                self.failed.insert(tried);
                self.emit(Event::Ran {
                    step: id,
                    ok: false,
                    detail,
                    ms,
                });
                None
            }
            End::Yield(job) => {
                self.yielded(*job);
                None
            }
            End::Stopped => None,
        }
    }

    fn yielded(&mut self, job: Job) {
        if self.mode() == Mode::Autopilot {
            self.pause("you are using the computer; going on when you are done");
            self.waiting.push_back(job);
        } else {
            self.pause("you took over; allow the step again to go on");
            self.hold(job, "you took over".into());
        }
    }
}
