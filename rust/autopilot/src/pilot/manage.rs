//! One line of the list, managed by its id: read it, send it text, answer its
//! question, stop it, or start another. Every act looks again first, so it
//! lands in what was named or nowhere.

use super::lock;
use super::run::{same, Core, End, Job, Seen};
use crate::guard::{self, Context, Kind as Ask};
use crate::terminals::lines::window_of;
use crate::{Act, Caller, Event, Line, Mode, Source, State, Step, Terminal, Verdict};
use anyhow::{anyhow, bail, Context as _, Result};
use serde_json::{json, Value};
use std::time::Instant;

/// Lines `read` returns when not told, and at most.
const READ: usize = 100;
const MOST: usize = 2000;

/// What to do with the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Read {
        id: String,
        lines: Option<usize>,
    },
    Send {
        id: String,
        text: String,
        enter: bool,
    },
    Answer {
        id: String,
        text: String,
        /// The question as whoever answers saw it.
        question: Option<String>,
    },
    Stop {
        id: String,
    },
    Start {
        folder: String,
        program: String,
    },
}

impl Request {
    /// The request `action` names, with its arguments.
    pub fn read(action: &str, args: &Value) -> Result<Request> {
        let text = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
                .with_context(|| format!("`{key}` is required"))
        };
        Ok(match action {
            "read" => Request::Read {
                id: text("id")?,
                lines: args
                    .get("lines")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize),
            },
            "send" => Request::Send {
                id: text("id")?,
                text: text("text")?,
                enter: args.get("enter") != Some(&Value::Bool(false)),
            },
            "answer" => Request::Answer {
                id: text("id")?,
                text: text("text")?,
                question: text("question").ok(),
            },
            "stop" => Request::Stop { id: text("id")? },
            "start" => Request::Start {
                folder: text("folder")?,
                program: text("program")?,
            },
            other => bail!("there is no `{other}`"),
        })
    }
}

fn keys(chord: &str) -> Act {
    Act::Keys {
        chord: vec![chord.to_string()],
    }
}

/// The acts that give `text` as the answer to the question `terminal` is at: a
/// numbered choice is reached with the arrows, anything else is typed.
pub(super) fn reply(terminal: &Terminal, text: &str) -> Result<Vec<Act>> {
    let question = terminal
        .question
        .as_deref()
        .context("it is not at a question that can be read whole")?;
    let prompt = guard::question(question);
    if prompt.secret {
        bail!("a password or permission prompt is the person's to answer at that computer");
    }
    if let (Ask::Menu(choices), Ok(n)) = (&prompt.kind, text.parse::<usize>()) {
        if n == 0 || n > choices.len() {
            bail!("there are choices 1 to {}", choices.len());
        }
        let at = choices
            .iter()
            .position(|c| c.cursor)
            .context("where the cursor stands cannot be told")?;
        let (arrow, moves) = match n - 1 {
            to if to >= at => ("down", to - at),
            to => ("up", at - to),
        };
        let mut acts: Vec<Act> = (0..moves).map(|_| keys(arrow)).collect();
        acts.push(keys("enter"));
        return Ok(acts);
    }
    typing(text, true)
}

fn typing(text: &str, enter: bool) -> Result<Vec<Act>> {
    if text.chars().any(char::is_control) {
        bail!("send one line at a time, with no control characters");
    }
    let mut acts = Vec::new();
    if !text.is_empty() {
        acts.push(Act::Type { text: text.into() });
    }
    if enter {
        acts.push(keys("enter"));
    }
    if acts.is_empty() {
        bail!("there is nothing to send");
    }
    Ok(acts)
}

impl Core {
    /// Scans and publishes the list when it changed.
    pub(super) fn lines(&mut self, terminals: &[Terminal]) -> Vec<Line> {
        let lines = self.parts.watch.lines(terminals);
        let changed = {
            let mut state = lock(&self.shared.state);
            let changed = state.lines != lines;
            state.lines.clone_from(&lines);
            changed
        };
        if changed {
            self.shared.publish(&Event::Lines {
                lines: lines.clone(),
            });
            self.shared.computed();
        }
        lines
    }

    pub(super) fn manage(&mut self, by: &Caller, request: Request) -> Result<Value> {
        let since = Instant::now();
        let terminals = self.scan()?;
        let lines = self.lines(&terminals);
        let find = |id: &str| {
            lines
                .iter()
                .find(|l| l.id == id)
                .ok_or_else(|| anyhow!("there is no `{id}` now; it may have finished"))
        };
        match request {
            Request::Read { id, lines: n } => {
                let line = find(&id)?;
                let n = n.unwrap_or(READ).clamp(1, MOST);
                let text = match window_of(&line.id) {
                    Some(element) => {
                        let text = self.parts.native.text(element, n.saturating_mul(200))?;
                        let all: Vec<&str> = text.trim_end().lines().collect();
                        crate::terminals::clean(&all[all.len().saturating_sub(n)..].join("\n"))
                    }
                    None => self.parts.watch.content(&line.id, n)?,
                };
                Ok(json!({ "text": text }))
            }
            Request::Stop { id } => {
                let line = find(&id)?;
                // Ending someone's work cannot be undone.
                if *by != Caller::Person {
                    bail!("only the person stops an agent; ask them to");
                }
                self.parts.watch.finish(&line.id, &terminals)?;
                Ok(json!({ "stopped": id }))
            }
            Request::Start { folder, program } => {
                if *by != Caller::Person && self.mode() != Mode::Autopilot {
                    bail!("outside Autopilot only the person starts an agent");
                }
                let id = self.parts.watch.begin(&folder, &program)?;
                Ok(json!({ "id": id }))
            }
            Request::Send { id, text, enter } => {
                let acts = typing(&text, enter)?;
                self.deliver(by, find(&id)?, &terminals, acts, since)
            }
            Request::Answer { id, text, question } => {
                let line = find(&id)?;
                if line.state != State::Asking {
                    bail!("it is not asking anything now; nothing was sent");
                }
                if question.is_some() && same(&question) != same(&line.question) {
                    bail!("the question changed; nothing was sent");
                }
                let terminal = self.terminal(&line.id, &terminals)?;
                let acts = reply(&terminal, &text)?;
                self.deliver(by, line, &terminals, acts, since)
            }
        }
    }

    fn terminal(&self, id: &str, terminals: &[Terminal]) -> Result<Terminal> {
        match window_of(id) {
            Some(element) => terminals.iter().find(|t| t.element == element).cloned(),
            None => self.parts.watch.seen(id),
        }
        .ok_or_else(|| anyhow!("that terminal is gone"))
    }

    /// Puts `acts` before the guard for one line and carries them out if it
    /// lets them.
    fn deliver(
        &mut self,
        by: &Caller,
        line: &Line,
        terminals: &[Terminal],
        mut acts: Vec<Act>,
        since: Instant,
    ) -> Result<Value> {
        if !line.send {
            bail!("it takes no input from here: it can be read and stopped");
        }
        let terminal = self.terminal(&line.id, terminals)?;
        let window = window_of(&line.id);
        if let Some(element) = window {
            acts.insert(0, Act::Reach { element });
        }
        let once = *by == Caller::Person;
        let step = Step {
            id: self.number(),
            acts,
            target: format!("{} {}", line.program, line.id),
            terminal: Some(terminal.element),
            why: "sent from the list of terminals".into(),
            risk: crate::Risk::Final,
            source: Source::Rule,
        };
        let context = match window {
            Some(_) => self.context(&step.acts, Some(&terminal), "", once, by)?,
            None => Context {
                elements: Vec::new(),
                window: None,
                screen: self.parts.watch.content(&line.id, 200)?,
                terminal: Some(terminal.clone()),
                ..self.context(&[], None, "", once, by)?
            },
        };
        let mut job = Job {
            step,
            asked: String::new(),
            goal: 0,
            done: 0,
            once,
            detail: "sent",
            by: by.clone(),
            mode: self.mode(),
            grant: None,
            epoch: self.epoch(),
            since,
            seen: Seen {
                terminal: Some(terminal),
                ..Seen::default()
            },
            left: None,
        };
        job.step.risk = guard::risk(&job.step, &context);
        match guard::judge(job.mode, &job.step, &context) {
            Verdict::Run => {}
            // A window's step waits for the person there, as any other does.
            Verdict::Hold { reason } if window.is_some() => {
                let step = job.step.id;
                self.hold(job, reason.clone());
                return Ok(json!({ "held": step, "reason": reason }));
            }
            Verdict::Hold { reason } => bail!("not sent: {reason}; a person has to send it"),
            Verdict::Refuse { reason } => bail!("not sent: {reason}"),
        }
        let id = job.step.id;
        let done = match window {
            Some(_) => match self.run(job) {
                End::Done(_) => Ok(()),
                End::Failed(why) => Err(anyhow!(why)),
                End::Vain(vain) => Err(anyhow!("{vain}")),
                End::Unsure(why) => Err(anyhow!("not confirmed: {why}")),
                End::Yield(_) => Err(anyhow!("someone is using that computer; nothing was sent")),
                End::Stopped => Err(anyhow!("stopped")),
            },
            None => self.pressed(&line.id, &job),
        };
        self.emit(Event::Ran {
            step: id,
            ok: done.is_ok(),
            detail: done
                .as_ref()
                .err()
                .map_or_else(|| "sent".into(), |e| format!("{e:#}")),
            ms: u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX),
            goal: None,
        });
        done.map(|()| json!({ "sent": true }))
    }

    /// Sends a job's acts to a pane, looking again before each.
    fn pressed(&mut self, id: &str, job: &Job) -> Result<()> {
        let Some(was) = &job.seen.terminal else {
            bail!("there is no pane");
        };
        for (at, act) in job.step.acts.iter().enumerate() {
            let terminals = self.scan()?;
            self.lines(&terminals);
            let now = self.terminal(id, &terminals)?;
            if now.program != was.program || now.own != was.own {
                bail!("the terminal now runs something else");
            }
            // Typed text changes the line under the question, not the question.
            let typed = job.step.acts[..at]
                .iter()
                .any(|a| matches!(a, Act::Type { .. }));
            if !typed && same(&now.question) != same(&was.question) {
                bail!("the question changed; nothing was sent");
            }
            if !self.live(job.epoch) {
                bail!("stopped");
            }
            self.parts.watch.press(id, act)?;
        }
        Ok(())
    }
}
