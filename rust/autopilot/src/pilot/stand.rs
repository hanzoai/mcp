//! Autopilot's standing work: the terminals are watched, and one that waits
//! gets an answer put before the guard.

use super::lock;
use super::run::{same, Core};
use crate::brain::{self, Plan, Screen};
use crate::guard;
use crate::{Mode, Source, State, Terminal};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

impl Core {
    pub(super) fn tick(&mut self) {
        let terminals = match self.scan() {
            Ok(terminals) => terminals,
            Err(e) => {
                let reason = format!("the terminals could not be read: {e}");
                if self.complaint.as_ref() != Some(&reason) {
                    self.complaint = Some(reason.clone());
                    self.pause(reason);
                }
                return;
            }
        };
        self.complaint = None;
        // A held answer to a question that is gone answers nothing.
        self.drop_held(|job| {
            job.seen.terminal.as_ref().is_some_and(|seen| {
                seen.question.is_some()
                    && !terminals.iter().any(|t| {
                        t.element == seen.element && same(&t.question) == same(&seen.question)
                    })
            })
        });
        self.handled.retain(|element, q| {
            terminals
                .iter()
                .any(|t| t.element == *element && same(&t.question) == *q)
        });
        let mode = self.mode();
        if mode == Mode::Manual {
            return;
        }
        let quiet = match self.parts.native.idle() {
            Ok(idle) => idle >= self.pace.quiet,
            Err(_) => false,
        };
        if mode == Mode::Autopilot {
            if !quiet {
                return;
            }
            if let Some(mut job) = self.waiting.pop_front() {
                lock(&self.shared.state).paused = None;
                // What the person has been at is not acted on unasked: they may
                // have done the step themselves.
                if job.left.is_some() && job.left != self.front() {
                    self.hold(job, "the screen changed while you were using it".into());
                    return;
                }
                job.since = Instant::now();
                let (asked, used, by, epoch) =
                    (job.asked.clone(), job.used, job.by.clone(), job.epoch);
                if let Some(goal) = self.go(job) {
                    if !asked.is_empty() {
                        self.request(goal, asked, by, used, Instant::now(), epoch);
                    }
                }
                return;
            }
        }
        for terminal in terminals.iter().filter(|t| t.state == State::Asking) {
            let question = same(&terminal.question);
            if terminal.own
                || terminal.tty.is_none()
                || self.handled.get(&terminal.element) == Some(&question)
            {
                continue;
            }
            if self.propose(terminal) {
                self.handled.insert(terminal.element, question);
            }
        }
    }

    /// Puts an answer to a waiting terminal before the guard: habit first, then
    /// a model. False to try again later.
    fn propose(&mut self, terminal: &Terminal) -> bool {
        let Some(question) = &terminal.question else {
            return false;
        };
        if guard::question(question).secret {
            return true;
        }
        let epoch = self.shared.epoch.load(Ordering::SeqCst);
        let cwd = terminal.cwd.as_deref().unwrap_or("");
        let habit = match self.parts.store.habit(question, &terminal.program, cwd) {
            Ok(habit) => habit,
            Err(e) => {
                self.pause(format!("habits could not be read: {e}"));
                None
            }
        };
        let (answer, source) = match habit {
            Some((answer, _, _)) => (answer, Source::Habit),
            None => {
                if Instant::now() < self.retry {
                    return false;
                }
                match self.parts.brain.answer(terminal) {
                    Ok(Some((answer, source))) => (answer.to_string(), source),
                    Ok(None) => return true,
                    Err(e) => {
                        self.retry = Instant::now() + Duration::from_secs(30);
                        let reason = e.to_string();
                        if self.complaint.as_ref() != Some(&reason) {
                            self.pause(reason);
                        }
                        return false;
                    }
                }
            }
        };
        let Some(acts) = brain::reply(terminal, &answer) else {
            return true;
        };
        if !self.live(epoch) {
            return true;
        }
        let screen = Screen {
            terminals: self.shown.clone(),
            ..Screen::default()
        };
        let plan = Plan {
            acts,
            target: format!(
                "{} in {}",
                terminal.program,
                terminal.cwd.as_deref().unwrap_or("an unknown directory")
            ),
            terminal: Some(terminal.element),
            why: format!("Answer \"{answer}\" to the waiting question."),
            source,
        };
        let job = self.job(
            plan,
            &screen,
            String::new(),
            Instant::now()
                .checked_sub(self.pace.quiet)
                .unwrap_or_else(Instant::now),
            epoch,
        );
        self.put(job);
        true
    }
}
