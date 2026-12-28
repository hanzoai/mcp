//! Putting a held step before the person. The desktop app passes its own
//! window; every other holder of the seat asks through the system's dialog.
//!
//! This stops a request from approving itself. It does not stop a program that
//! already runs as the person, which can click the question.

use crate::pilot::Pending;
use crate::{Act, Caller, Risk};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(test, target_os = "linux"))]
mod tests;

/// What the person said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Once,
    Always,
    No,
    /// Nothing, in the time given. The step is dropped, not remembered as
    /// turned down.
    Silence,
}

/// Carries the answer back to the pilot. Dropped unanswered, the step stays held.
pub struct Reply(Box<dyn FnOnce(Answer) + Send>);

impl Reply {
    pub fn new(to: impl FnOnce(Answer) + Send + 'static) -> Reply {
        Reply(Box::new(to))
    }

    pub fn send(self, answer: Answer) {
        (self.0)(answer)
    }
}

/// One held step, with who wants it and where it lands.
#[derive(Clone, Debug)]
pub struct Question {
    pub caller: Caller,
    /// The application it works in.
    pub app: String,
    pub pending: Pending,
}

pub trait Ask: Send + Sync {
    /// The desktop app's own window: it comes before any other holder of the
    /// seat, and a question on it waits as long as the person likes.
    fn window(&self) -> bool {
        false
    }

    /// Shows the question and returns at once. An error is the sentence saying
    /// why nothing could be shown.
    fn ask(&self, question: Question, reply: Reply) -> Result<(), String>;
}

/// The longest act a system question shows whole; a longer one is not asked
/// there, since a cut-off question cannot be judged.
const LONG: usize = 240;
const LINES: usize = 8;

/// Text on one line, with nothing in it that can hide or reorder what is read.
fn plain(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c == ' ' || c.is_ascii_graphic() || (!c.is_ascii() && c.is_alphanumeric()) {
                c.to_string()
            } else {
                c.escape_unicode().to_string()
            }
            .chars()
            .collect::<Vec<_>>()
        })
        .collect()
}

/// What a step will do, in one sentence, with what it will send.
pub(crate) fn sentence(step: &crate::Step) -> String {
    let acts: Vec<String> = step.acts.iter().map(|a| line(a, &step.target)).collect();
    format!("{}.", acts.join(", then "))
}

fn line(act: &Act, target: &str) -> String {
    match act {
        Act::Type { text } => format!("type \"{}\"", plain(text)),
        Act::Keys { chord } => format!("press {}", plain(&chord.join("+"))),
        Act::Open { target } => format!("open {}", plain(target)),
        Act::Press { .. } => format!("press {}", plain(target)),
        Act::Click { x, y, count, .. } => format!("click {count} at {x},{y}"),
        Act::Drag { from, to, .. } => format!("drag {from:?} to {to:?}"),
        Act::Scroll { x, y, lines, .. } => format!("scroll {lines} at {x},{y}"),
        Act::Move { x, y } => format!("move the pointer to {x},{y}"),
        Act::Focus { .. } => format!("bring forward {}", plain(target)),
        Act::Reach { .. } => format!("put the keyboard in {}", plain(target)),
        Act::Hold { chord } => format!("hold {}", plain(&chord.join("+"))),
        Act::Release { chord } => format!("let go of {}", plain(&chord.join("+"))),
        Act::Set { value, .. } => format!("set {} to \"{}\"", plain(target), plain(value)),
        Act::Shape { .. } | Act::Place { .. } => format!("arrange {}", plain(target)),
        Act::Close { .. } => format!("close {}", plain(target)),
    }
}

/// The title and body of a question: who, in which application, and every act.
/// Nothing a model or a caller wrote about its own intent is shown.
pub fn words(question: &Question) -> Result<(String, String), String> {
    let (who, called) = match &question.caller {
        Caller::Person => ("Hanzo".to_string(), None),
        Caller::Agent { name } => ("another program".to_string(), Some(plain(name))),
        Caller::Remote { person, device } => {
            (format!("{} on {}", plain(person), plain(device)), None)
        }
    };
    let step = &question.pending.step;
    let title = format!("Allow {who} to act in {}?", plain(&question.app));
    let mut body: Vec<String> = called
        .map(|name| format!("It calls itself {name}."))
        .into_iter()
        .collect();
    body.push(plain(&step.target));
    body.extend(step.acts.iter().map(|a| line(a, &step.target)));
    if step.risk == Risk::Final {
        body.push("This may not be undone.".into());
    }
    if body.len() > LINES || body.iter().map(|l| l.chars().count()).sum::<usize>() > LONG {
        return Err("the step is too long to show in a question; open the desktop app".into());
    }
    Ok((title, body.join("\n")))
}

/// The system's own question.
#[derive(Default)]
pub struct System;

impl Ask for System {
    fn ask(&self, question: Question, reply: Reply) -> Result<(), String> {
        let (title, body) = words(&question)?;
        let always = question.pending.grant.is_some();
        #[cfg(target_os = "linux")]
        return linux::ask(None, title, body, always, reply);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (title, body, always, reply);
            Err("this system cannot show the question yet; open the desktop app".into())
        }
    }
}
