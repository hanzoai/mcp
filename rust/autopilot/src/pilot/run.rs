//! What the pilot's thread does: plan, check, act, verify.

use super::act::DEEP;
use super::{lock, Pace, Parts, Pending, Shared};
use crate::brain::{self, Plan, Screen, Thought};
use crate::guard::{self, Context, Kind, Prompt};
use crate::{Act, Element, Event, Mode, Rect, Risk, Role, Step, Terminal, Verdict};
use anyhow::Result;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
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
    /// Parts of the request still to do after this step.
    pub(super) rest: VecDeque<String>,
    /// Acts the request has used.
    pub(super) used: usize,
    /// Acts of this step already sent.
    pub(super) done: usize,
    pub(super) once: bool,
    pub(super) epoch: u64,
    /// Input newer than this is the person taking over.
    pub(super) since: Instant,
    pub(super) seen: Seen,
}

/// What was there when the step was chosen.
#[derive(Clone, Default)]
pub(super) struct Seen {
    pub(super) terminal: Option<Terminal>,
    pub(super) window: Option<u64>,
    pub(super) elements: Vec<Element>,
}

pub(super) enum End {
    Done(String),
    Failed(String),
    /// The person is using the computer.
    Yield(Box<Job>),
    /// Stopped; nothing more is said or sent.
    Stopped,
}

pub(super) struct Core {
    pub(super) parts: Parts,
    pub(super) shared: Arc<Shared>,
    pub(super) pace: Pace,
    next: u64,
    held: HashMap<u64, Job>,
    /// Autopilot's jobs waiting for a quiet spell.
    pub(super) waiting: VecDeque<Job>,
    refused: Vec<(u64, String)>,
    always: HashSet<String>,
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
pub(super) fn same(question: &Option<String>) -> String {
    question
        .as_deref()
        .unwrap_or("")
        .chars()
        .filter(|c| !matches!(c, '❯' | '›' | '>') && !c.is_whitespace())
        .collect()
}

fn key(step: &Step, question: &Option<String>) -> String {
    format!("{:?} {:?} {}", step.terminal, step.acts, same(question))
}

/// The answer a step gives a waiting terminal, in one word where it has one.
fn said(step: &Step, terminal: &Terminal) -> Option<String> {
    let prompt: Prompt = guard::question(terminal.question.as_deref()?);
    if let Some(Act::Type { text }) = step.acts.iter().find(|a| matches!(a, Act::Type { .. })) {
        return Some(match text.as_str() {
            "y" => "yes".into(),
            "n" => "no".into(),
            other => other.into(),
        });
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
    pub(super) fn new(parts: Parts, shared: Arc<Shared>, pace: Pace) -> Core {
        Core {
            parts,
            shared,
            pace,
            next: 0,
            held: HashMap::new(),
            waiting: VecDeque::new(),
            refused: Vec::new(),
            always: HashSet::new(),
            failed: HashSet::new(),
            rates: HashMap::new(),
            handled: HashMap::new(),
            shown: Vec::new(),
            complaint: None,
            retry: Instant::now(),
        }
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
    ) -> Result<Context> {
        let native = &mut self.parts.native;
        let windows = native.windows()?;
        let mut context = Context {
            asked: asked.to_string(),
            refused: self.refused.clone(),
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
            context.always = self.always.contains(&t.program);
        } else {
            match native.look(None) {
                Ok(tree) => {
                    context.window = Some(tree.window);
                    context.elements = tree.elements;
                }
                Err(_) => context.window = windows.into_iter().find(|w| w.focused),
            }
            context.always = context
                .window
                .as_ref()
                .is_some_and(|w| self.always.contains(&w.app));
        }
        Ok(context)
    }

    pub(super) fn ask(&mut self, text: &str, at: Instant, epoch: u64) {
        if !self.live(epoch) {
            return;
        }
        lock(&self.shared.state).paused = None;
        self.failed.clear();
        self.request(brain::split(text).into(), text.to_string(), 0, at, epoch);
    }

    /// Plans and carries out the parts of a request until one has to wait.
    pub(super) fn request(
        &mut self,
        mut parts: VecDeque<String>,
        asked: String,
        mut used: usize,
        since: Instant,
        epoch: u64,
    ) {
        while let Some(part) = parts.pop_front() {
            if !self.live(epoch) {
                return;
            }
            let screen = match self.look() {
                Ok(screen) => screen,
                Err(e) => return self.reply(format!("The screen could not be read: {e}")),
            };
            let thought = {
                let Parts { brain, native, .. } = &mut self.parts;
                let rect = screen.window.as_ref().map(|w| w.rect);
                brain.plan(&part, &screen, &mut || native.shot(rect))
            };
            let plan = match thought {
                Ok(Thought::Act(plan)) => plan,
                Ok(Thought::Say(text)) => {
                    self.reply(text);
                    continue;
                }
                Ok(Thought::Ask(text)) => return self.reply(text),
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
                rest: std::mem::take(&mut parts),
                used,
                ..job
            };
            match self.put(job) {
                Some(rest) => parts = rest,
                None => return,
            }
        }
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
        let seen = Seen {
            terminal,
            window: screen.window.as_ref().map(|w| w.id),
            elements: screen.elements.clone(),
        };
        Job {
            step,
            asked,
            rest: VecDeque::new(),
            used: 0,
            done: 0,
            once: false,
            epoch,
            since,
            seen,
        }
    }

    /// Judges a new step, then runs, holds or refuses it. Returns what is left
    /// of the request when it ran.
    pub(super) fn put(&mut self, mut job: Job) -> Option<VecDeque<String>> {
        let context = match self.context(job.seen.terminal.as_ref(), &job.asked, false) {
            Ok(context) => context,
            Err(e) => {
                self.reply(format!("The screen could not be read: {e}"));
                return None;
            }
        };
        job.step.risk = guard::risk(&job.step, &context);
        let verdict = guard::judge(self.mode(), &job.step, &context);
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
        // One held step for each terminal.
        if let Some(element) = job.step.terminal {
            self.drop_held(|held| held.step.terminal == Some(element));
        }
        lock(&self.shared.state).pending.push(Pending {
            step: job.step.clone(),
            reason,
        });
        self.held.insert(job.step.id, job);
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
        self.refused
            .extend(what.into_iter().map(|w| (terminal.element, w)));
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
        if allow && self.mode() == Mode::Manual {
            return self
                .reply("Manual only proposes. Switch to Cowork or Autopilot to have it run.");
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
        if always {
            let app = job
                .seen
                .terminal
                .as_ref()
                .map(|t| t.program.clone())
                .or_else(|| {
                    let windows = self.parts.native.windows().unwrap_or_default();
                    windows
                        .into_iter()
                        .find(|w| Some(w.id) == job.seen.window)
                        .map(|w| w.app)
                });
            self.always.extend(app);
        }
        job.once = true;
        job.since = at;
        job.epoch = epoch;
        let taught = job
            .seen
            .terminal
            .clone()
            .and_then(|t| said(&job.step, &t).map(|a| (t, a)));
        let (asked, used) = (job.asked.clone(), job.used);
        if let Some(rest) = self.go(job) {
            if let Some((terminal, answer)) = taught {
                self.learn(&terminal, &answer);
            }
            self.request(rest, asked, used, at, epoch);
        }
    }

    /// Runs a job to its end. Returns what is left of the request when it worked.
    pub(super) fn go(&mut self, job: Job) -> Option<VecDeque<String>> {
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
        let rest = job.rest.clone();
        let end = self.run(job);
        let ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        match end {
            End::Done(detail) => {
                self.emit(Event::Ran {
                    step: id,
                    ok: true,
                    detail,
                    ms,
                });
                Some(rest)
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
