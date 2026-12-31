//! What the pilot's thread does: plan, check, act, verify.

use super::act::{Vain, DEEP};
use super::view::front;
use super::{lock, Command, Pace, Parts, Pending, Shared};
use crate::apps;
use crate::ask::{Answer, Ask, Question, Reply};
use crate::brain::{Eyes, Menus, Plan, Screen, Status, Word};
use crate::guard::{self, Context, Grant, Kind, Prompt};
use crate::{Act, Caller, Element, Event, Mode, Native, Rect, Risk, Role, Step, Terminal, Verdict};
use anyhow::Result;
use hanzo_computer::Shot;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest a screen is waited on to come to rest.
pub(super) const NOISY: Duration = Duration::from_millis(600);
/// Steps one terminal may be given in a minute.
const PER_MINUTE: usize = 6;
/// Refusals remembered.
const REFUSALS: usize = 200;

/// A step on its way, or waiting.
pub(super) struct Job {
    pub(super) step: Step,
    /// The request as the person put it; empty for standing work.
    pub(super) asked: String,
    /// The goal this step is part of; 0 for standing work.
    pub(super) goal: u64,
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
    /// The screen when the person took over.
    pub(super) left: Option<String>,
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
    /// It worked: what to report.
    Done(&'static str),
    Failed(String),
    /// Sent, and not seen to do what it was for.
    Vain(Vain),
    /// What cannot be taken back was sent, and not seen to land.
    Unsure(String),
    /// The person is using the computer.
    Yield(Box<Job>),
    /// Stopped; nothing more is said or sent.
    Stopped,
}

/// What the brain may look at beyond the controls.
pub(super) struct Sight<'a> {
    pub(super) native: &'a mut dyn Native,
    pub(super) rect: Option<Rect>,
    pub(super) shared: Arc<Shared>,
    /// The stop and the request this look belongs to.
    pub(super) epoch: u64,
    pub(super) turn: Option<u64>,
    /// Where the pointer was when the words were spoken.
    pub(super) point: Option<(i32, i32)>,
}

impl Eyes for Sight<'_> {
    fn shot(&mut self) -> Result<Shot> {
        self.native.shot(self.rect)
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        self.point.or_else(|| self.native.pointer().ok())
    }

    fn words(&mut self) -> Result<Vec<Word>> {
        self.native.read(self.rect)
    }

    fn hear(&mut self, so_far: &str) -> bool {
        let wanted = self.shared.epoch.load(Ordering::SeqCst) == self.epoch
            && self
                .turn
                .is_none_or(|t| self.shared.turn.load(Ordering::SeqCst) == t);
        if wanted {
            self.shared.publish(&Event::Answering {
                text: so_far.to_string(),
            });
        }
        wanted
    }

    fn menu(&mut self) -> Result<Vec<Element>> {
        self.native.menu(None)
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
    pub(super) failed: HashSet<String>,
    rates: HashMap<u64, VecDeque<Instant>>,
    /// Questions already dealt with, per terminal.
    pub(super) handled: HashMap<u64, String>,
    /// Agents stopped at a usage limit, per terminal.
    pub(super) rests: HashMap<u64, super::rest::Rest>,
    pub(super) shown: Vec<Terminal>,
    pub(super) complaint: Option<String>,
    pub(super) retry: Instant,
    /// Unfinished goals, by id.
    pub(super) goals: BTreeMap<u64, super::goals::Run>,
    /// The goal that had the last turn.
    pub(super) last: u64,
    /// The person's request under way; a newer one ends a quick one.
    pub(super) heard: u64,
    /// What a yes allowed until the next request.
    pub(super) lent: Vec<Grant>,
    /// The goal whose question the person's next words may answer.
    pub(super) open: Option<u64>,
    /// The mode last seen, so only a change of it counts.
    was: Mode,
    /// When an act was last sent and the screen not yet waited for.
    pub(super) stirred: Option<Instant>,
    /// What has been said unasked.
    pub(super) hints: super::hint::Hints,
    /// Where the pointer was as the words of the request under way came.
    pub(super) trail: VecDeque<(Instant, (i32, i32))>,
    /// How long the last requests took.
    pub(super) took: VecDeque<super::Took>,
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
        brain.set_apps(&apps);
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
            rests: HashMap::new(),
            shown: Vec::new(),
            complaint: None,
            retry: Instant::now(),
            goals: BTreeMap::new(),
            last: 0,
            heard: 0,
            lent: Vec::new(),
            open: None,
            was: Mode::default(),
            stirred: None,
            hints: super::hint::Hints::new(pace.gap),
            trail: VecDeque::new(),
            took: VecDeque::new(),
        };
        match core.parts.store.get("mode") {
            Ok(Some(mode)) => {
                // Anything unreadable there leaves Manual.
                lock(&core.shared.state).mode = serde_json::from_str(&mode).unwrap_or_default();
            }
            Ok(None) => {}
            Err(e) => core.pause(format!("the settings could not be read: {e}")),
        }
        core.was = core.mode();
        core.resume();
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
                goal: self.goal_of(step),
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
    pub(super) fn emit(&mut self, event: Event) {
        if let Err(e) = self.parts.store.log(&event) {
            self.shared.publish(&Event::Paused {
                reason: format!("the history could not be written: {e}"),
            });
        }
        self.shared.publish(&event);
    }

    pub(super) fn reply(&mut self, text: impl Into<String>) {
        self.say(0, text);
    }

    /// A reply on behalf of `goal`; 0 for none.
    pub(super) fn say(&mut self, goal: u64, text: impl Into<String>) {
        self.emit(Event::Reply {
            text: text.into(),
            goal: Some(goal).filter(|g| *g != 0),
        });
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
        // A step held under one mode is not the other's to run.
        if std::mem::replace(&mut self.was, mode) != mode {
            // A quick request ends with it; a terminal's question and long work
            // are judged afresh under the new one.
            self.end_quick("the mode changed");
            self.end_held("the mode changed", |job| job.step.terminal.is_none());
        }
        // What waited on Autopilot waits on the person now, and the other way
        // round a question is looked at afresh.
        self.waiting.clear();
        self.handled.clear();
        self.unhint();
        if mode != Mode::Autopilot {
            self.rests.clear();
        }
        self.unpark();
    }

    pub(super) fn stopped(&mut self) {
        self.held.clear();
        self.waiting.clear();
        self.rests.values_mut().for_each(super::rest::Rest::end);
        self.lent.clear();
        self.unask();
        self.unhint();
        self.end_all();
    }

    /// Nothing is being asked in words any more.
    pub(super) fn unask(&mut self) {
        self.open = None;
        self.parts.brain.forget_choice();
    }

    /// Lets go of held steps, saying why each one will not run.
    pub(super) fn end_held(&mut self, why: &str, gone: impl Fn(&Job) -> bool) {
        let mut ids: Vec<u64> = self
            .held
            .iter()
            .filter(|(_, job)| gone(job))
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        for step in ids {
            let goal = self.goal_of(step);
            self.drop_held(|job| job.step.id == step);
            self.unsent(goal.unwrap_or(0));
            self.emit(Event::Ran {
                step,
                ok: false,
                detail: why.into(),
                ms: 0,
                goal,
            });
        }
    }

    /// The step the person was asked about last.
    pub(super) fn last_held(&self) -> Option<(u64, Risk)> {
        self.held
            .iter()
            .max_by_key(|(id, _)| **id)
            .map(|(id, job)| (*id, job.step.risk))
    }

    /// Before the next step is chosen from the screen: an act that nothing
    /// proved to have landed is given until the screen rests.
    pub(super) fn calm(&mut self) {
        /// The screen rests once nothing is reported for this long.
        const QUIET: Duration = Duration::from_millis(80);
        if let Some(at) = self.stirred.take() {
            // A platform that cannot tell is not waited on.
            while at.elapsed() < NOISY && self.parts.native.wait(QUIET).unwrap_or(false) {}
        }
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

    pub(super) fn look(&mut self) -> Result<Screen> {
        let terminals = self.scan()?;
        let native = &mut self.parts.native;
        let windows = native.windows()?;
        // A window without readable controls still has rules that apply.
        let (mut window, elements) = match native.look(None) {
            Ok(tree) => (Some(tree.window), tree.elements),
            Err(_) => (front(&windows).cloned(), Vec::new()),
        };
        // A picture covers only what is on the display, so that is what a point
        // in it is measured against.
        let size = native.screen()?;
        if let Some(window) = &mut window {
            let (w, h) = size;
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
            size,
            elements,
            terminals,
            // The menu bar of macOS lists every command.
            menus: if cfg!(target_os = "macos") {
                Menus::Complete
            } else {
                Menus::Partial
            },
        })
    }

    /// What `guard` needs to judge `step` as things are now.
    pub(super) fn context(
        &mut self,
        acts: &[Act],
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
            grants: self.grants.iter().chain(&self.lent).cloned().collect(),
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
                Err(_) => context.window = front(&windows).cloned(),
            }
            self.reveal(&mut context.elements, acts);
        }
        Ok(context)
    }

    /// A new step's number.
    pub(super) fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Which stop work belongs to.
    pub(super) fn epoch(&self) -> u64 {
        self.shared.epoch.load(Ordering::SeqCst)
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
        let mut elements = screen.elements.clone();
        self.reveal(&mut elements, &step.acts);
        let seen = Seen {
            app,
            terminal,
            window: screen.window.as_ref().map(|w| w.id),
            elements,
        };
        Job {
            step,
            asked,
            goal: 0,
            done: 0,
            once: false,
            detail: "done",
            by: Caller::Person,
            mode: self.mode(),
            grant: None,
            epoch,
            since,
            seen,
            left: None,
        }
    }

    /// Adds the closed menu commands `acts` press, which no look lists.
    fn reveal(&mut self, elements: &mut Vec<Element>, acts: &[Act]) {
        for act in acts {
            let Act::Press { element } = act else {
                continue;
            };
            if elements.iter().any(|e| e.id == *element) {
                continue;
            }
            // A command that cannot be listed stays unknown, and is asked about.
            let menu = self.parts.native.menu(None).unwrap_or_default();
            elements.extend(menu.into_iter().find(|e| e.id == *element));
        }
    }

    /// Judges a new step, then runs, holds or refuses it.
    pub(super) fn put(&mut self, mut job: Job) {
        let context = match self.context(
            &job.step.acts,
            job.seen.terminal.as_ref(),
            &job.asked,
            false,
            &job.by,
        ) {
            Ok(context) => context,
            Err(e) => {
                let why = format!("The screen could not be read: {e}");
                return self.ask_person(job.goal, why);
            }
        };
        job.step.risk = guard::risk(&job.step, &context);
        job.grant = guard::grant(&job.step, &context);
        let verdict = guard::judge(self.mode(), &job.step, &context);
        if verdict == Verdict::Run {
            match self.yields(&job, &context) {
                Ok(true) => return self.unsent(job.goal),
                Ok(false) => {}
                Err(e) => return self.missed(job.goal, &format!("{e:#}")),
            }
        }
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
            goal: Some(job.goal).filter(|g| *g != 0),
        });
        match verdict {
            Verdict::Run => {
                self.go(job);
            }
            Verdict::Hold { reason } => self.hold(job, reason),
            Verdict::Refuse { reason } => {
                self.turned_down(&job);
                let why = format!("Not done: {reason}.");
                self.end(job.goal, Status::Failed, &why);
                self.say(job.goal, why);
            }
        }
    }

    pub(super) fn hold(&mut self, job: Job, reason: String) {
        let pending = Pending {
            step: job.step.clone(),
            app: job.seen.app.clone(),
            reason,
            grant: job.grant.clone(),
        };
        lock(&self.shared.state).pending.push(pending.clone());
        self.holding(job.goal, job.step.id, &pending.reason);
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
            let goal = self.goal_of(id);
            self.drop_held(|job| job.step.id == id);
            self.emit(Event::Ran {
                step: id,
                ok: false,
                detail: why.clone(),
                ms: 0,
                goal,
            });
            let text = format!("Not done: {why}.");
            self.end(goal.unwrap_or(0), Status::Failed, &text);
            self.say(goal.unwrap_or(0), text);
        }
    }

    /// Nobody answered: the step goes, and nothing is learned from it.
    pub(super) fn silence(&mut self, id: u64, epoch: u64) {
        if !self.live(epoch) || !self.held.contains_key(&id) {
            return;
        }
        let goal = self.goal_of(id);
        self.drop_held(|job| job.step.id == id);
        self.emit(Event::Ran {
            step: id,
            ok: false,
            detail: "nobody answered".into(),
            ms: 0,
            goal,
        });
        self.ask_person(goal.unwrap_or(0), "nobody answered".into());
    }

    pub(super) fn drop_held(&mut self, gone: impl Fn(&Job) -> bool) {
        let ids: Vec<u64> = self
            .held
            .iter()
            .filter(|(_, j)| gone(j))
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            if let Some(job) = self.held.remove(id) {
                self.released(job.goal, *id);
            }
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
        if self.heed(id, allow, at, epoch) {
            return;
        }
        let Some(mut job) = self.held.remove(&id) else {
            return self.reply("That step is no longer waiting.");
        };
        lock(&self.shared.state).pending.retain(|p| p.step.id != id);
        lock(&self.shared.state).paused = None;
        let goal = job.goal;
        if !allow {
            self.turned_down(&job);
            if let Some(t) = job.seen.terminal.clone() {
                self.learn(&t, "no");
            }
            self.emit(Event::Ran {
                step: id,
                ok: false,
                detail: "you turned it down".into(),
                ms: 0,
                goal: Some(goal).filter(|g| *g != 0),
            });
            return self.end(goal, Status::Stopped, "you turned it down");
        }
        if let Some(grant) = job
            .grant
            .clone()
            .filter(|g| always && !self.grants.contains(g))
        {
            self.grants.push(grant);
            lock(&self.shared.state).grants.clone_from(&self.grants);
        }
        // Without "always", the application stays allowed until the next request.
        if let Some(grant @ Grant::App { .. }) = job.grant.clone() {
            self.lent.push(grant);
        }
        self.heard = self.shared.turn.load(Ordering::SeqCst);
        self.keep_on(job.goal);
        job.once = true;
        job.mode = self.mode();
        job.since = at;
        job.epoch = epoch;
        let taught = job
            .seen
            .terminal
            .clone()
            .and_then(|t| said(&job.step, &t).map(|a| (t, a)));
        self.allowed(&job);
        if self.go(job) {
            if let Some((terminal, answer)) = taught {
                self.learn(&terminal, &answer);
            }
        }
    }

    /// Runs a job to its end and tells whether it worked.
    pub(super) fn go(&mut self, job: Job) -> bool {
        let question = job.seen.terminal.as_ref().and_then(|t| t.question.clone());
        let (id, goal, epoch) = (job.step.id, job.goal, job.epoch);
        let ran = |ok: bool, detail: String, ms: u64| Event::Ran {
            step: id,
            ok,
            detail,
            ms,
            goal: Some(goal).filter(|g| *g != 0),
        };
        let tried = key(&job.step, &question);
        if self.failed.contains(&tried) {
            self.emit(ran(false, "that did not work before".into(), 0));
            self.say(goal, "That did not work before; not doing it again.");
            self.missed(goal, "that did not work before");
            return false;
        }
        if let Some(element) = job.step.terminal {
            let times = self.rates.entry(element).or_default();
            times.retain(|t| t.elapsed() < Duration::from_secs(60));
            if times.len() >= PER_MINUTE {
                let why = format!("too many steps in one minute for {}", job.step.target);
                self.pause(why.clone());
                self.ask_person(goal, why);
                return false;
            }
            times.push_back(Instant::now());
        }
        // Only a terminal's step is remembered here; a goal keeps its own on the
        // screen it failed on.
        let terminal = job.step.terminal.is_some();
        let start = Instant::now();
        let end = self.run(job);
        let ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.timed(goal, |took| took.acting += ms);
        match end {
            End::Done(detail) => {
                self.done(goal, detail);
                self.emit(ran(true, detail.into(), ms));
                true
            }
            End::Vain(vain) => {
                let why = vain.to_string();
                if terminal && !matches!(vain, Vain::Still) {
                    self.failed.insert(tried);
                }
                let ok = match vain {
                    // A scroll that was all there was to do, and showed nothing
                    // new, did not do it. On the way to something else it has.
                    Vain::Still if !self.spent(goal) => {
                        self.done(goal, &why);
                        true
                    }
                    // Something did change: the same act is not tried elsewhere.
                    Vain::Still | Vain::Differs => {
                        self.missed(goal, &why);
                        false
                    }
                    Vain::Unchanged | Vain::Unopened(_) if terminal => {
                        self.missed(goal, &why);
                        false
                    }
                    // Nothing came of it: the goal decides again without it.
                    Vain::Unchanged | Vain::Unopened(_) => {
                        self.persist(goal, &why);
                        false
                    }
                };
                self.emit(ran(ok, why, ms));
                ok
            }
            End::Unsure(why) => {
                if terminal {
                    self.failed.insert(tried);
                }
                let why = format!("not confirmed, so it is not tried again: {why}");
                self.emit(ran(false, why.clone(), ms));
                self.end(goal, Status::Failed, &why);
                self.say(goal, why);
                false
            }
            End::Failed(detail) => {
                if terminal {
                    self.failed.insert(tried);
                }
                self.emit(ran(false, detail.clone(), ms));
                self.missed(goal, &detail);
                false
            }
            End::Yield(job) => {
                self.yielded(*job);
                false
            }
            End::Stopped => {
                // Stop itself says so of everything at once.
                if self.live(epoch) {
                    self.emit(ran(false, "stopped".into(), ms));
                }
                false
            }
        }
    }

    /// What the front window holds, to tell whether the person changed it.
    pub(super) fn front(&mut self) -> Option<String> {
        let tree = self.parts.native.look(None).ok()?;
        Some(format!("{:?}{:?}", tree.window.id, tree.elements))
    }

    fn yielded(&mut self, mut job: Job) {
        if self.mode() == Mode::Autopilot {
            job.left = job.seen.terminal.is_none().then(|| self.front()).flatten();
            self.pause("you are using the computer; going on when you are done");
            self.park(job.goal);
            self.waiting.push_back(job);
        } else {
            self.pause("you took over; allow the step again to go on");
            self.hold(job, "you took over".into());
        }
    }
}
