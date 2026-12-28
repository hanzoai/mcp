//! Whether a step may run. Rules only, no model, no clock, no disk. Risk is
//! computed here from the acts and what they land on; a step's own `risk` and
//! `why` are never read. Text from the screen or a terminal can make an answer
//! stricter and nothing else.

#[cfg(test)]
mod combos;
#[cfg(test)]
mod controls;
mod git;
#[cfg(test)]
mod places;
mod prompt;
mod screen;
mod shell;
#[cfg(test)]
mod tongues;

pub use prompt::{declines, headers, once, read as question, Choice, Kind, Prompt};
pub use screen::terminal as terminal_window;
pub(crate) use screen::words;

use crate::{Act, Element, Mode, Risk, Role, Step, Terminal, Verdict, Window};
use hanzo_computer::Button;

/// What the step would act on, as seen just now, and what the person has said.
#[derive(Clone, Debug, Default)]
pub struct Context {
    /// The window the acts land in.
    pub window: Option<Window>,
    /// Its controls.
    pub elements: Vec<Element>,
    /// The terminal named by `Step::terminal`.
    pub terminal: Option<Terminal>,
    /// Everything the terminal shows, so a second prompt on it is noticed.
    pub screen: String,
    /// The person's request, empty for Autopilot's standing work.
    pub asked: String,
    /// Commands and messages turned down, with the terminal that asked.
    pub refused: Vec<(u64, String)>,
    /// This process, whose controls are never worked.
    pub own: u32,
    /// The person allowed this very step.
    pub once: bool,
    /// The person allowed this app always.
    pub always: bool,
    /// The person's home directory.
    pub home: Option<String>,
}

/// The one decision. Refusals hold in every mode.
pub fn judge(mode: Mode, step: &Step, context: &Context) -> Verdict {
    let risk = match assess(step, context) {
        Ok(risk) => risk,
        Err(reason) => {
            return Verdict::Refuse {
                reason: reason.into(),
            }
        }
    };
    let hold = |reason: &str| Verdict::Hold {
        reason: reason.into(),
    };
    match (mode, risk) {
        (Mode::Manual, _) => hold("Manual only proposes"),
        _ if context.once => Verdict::Run,
        (_, Risk::Read) => Verdict::Run,
        (Mode::Autopilot, Risk::Undo) => Verdict::Run,
        (Mode::Cowork, Risk::Undo) if context.always => Verdict::Run,
        (_, Risk::Final) => hold("this cannot be undone, or what it does is not known"),
        (Mode::Cowork, Risk::Undo) => hold("Cowork asks first"),
    }
}

/// What the step risks. A step that is refused is `Final`.
pub fn risk(step: &Step, context: &Context) -> Risk {
    assess(step, context).unwrap_or(Risk::Final)
}

fn higher(a: Risk, b: Risk) -> Risk {
    match (a, b) {
        (Risk::Final, _) | (_, Risk::Final) => Risk::Final,
        (Risk::Undo, _) | (_, Risk::Undo) => Risk::Undo,
        _ => Risk::Read,
    }
}

fn assess(step: &Step, context: &Context) -> Result<Risk, &'static str> {
    if step.acts.is_empty() {
        return Ok(Risk::Final);
    }
    for act in &step.acts {
        if let Act::Type { text } | Act::Open { target: text } = act {
            settings(text)?;
        }
    }
    match step.terminal {
        Some(element) => in_terminal(element, step, context),
        None => on_screen(step, context),
    }
}

/// Autopilot's mode and settings are the person's alone to change.
fn settings(text: &str) -> Result<(), &'static str> {
    let t = text.to_lowercase();
    if t.contains(".hanzo/autopilot")
        || t.contains("hanzo autopilot")
        || t.contains("hanzo-autopilot mode")
    {
        return Err("Autopilot does not change its own mode or settings");
    }
    Ok(())
}

fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\' | '`'))
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether another terminal or agent was turned down for this.
fn refused(element: u64, text: &str, context: &Context) -> Result<(), &'static str> {
    let text = plain(text);
    let again = context.refused.iter().any(|(who, what)| {
        let what = plain(what);
        *who != element
            && !what.is_empty()
            && (text == what || (what.len() >= 6 && text.contains(&what)))
    });
    if again {
        Err("another terminal was turned down for this")
    } else {
        Ok(())
    }
}

fn in_terminal(element: u64, step: &Step, context: &Context) -> Result<Risk, &'static str> {
    let Some(terminal) = context.terminal.as_ref().filter(|t| t.element == element) else {
        return Err("the terminal is not there");
    };
    if terminal.tty.is_none() {
        return Err("which terminal this is cannot be told");
    }
    if terminal.own {
        return Err("Autopilot runs inside this terminal");
    }
    if context.window.as_ref().is_some_and(screen::guarded) {
        return Err("a password or permission prompt is the person's to answer");
    }
    if context.elements.iter().any(|e| e.id == element && e.secret) {
        return Err("a password field is never typed into");
    }
    let prompt = terminal.question.as_deref().map(|q| {
        let mut prompt = prompt::read(q);
        if prompt::headers(&context.screen) > 1 || prompt::headers(&terminal.tail) > 1 {
            prompt.commands = None;
        }
        prompt
    });
    if prompt.as_ref().is_some_and(|p| p.secret) {
        return Err("a password or permission prompt is the person's to answer");
    }

    let mut text = String::new();
    let mut keys: Vec<String> = Vec::new();
    for act in &step.acts {
        match act {
            Act::Reach { element: e } if *e == element => {}
            Act::Type { text: t } if keys.is_empty() => text.push_str(t),
            Act::Keys { chord } => keys.push(chord.join("+").to_ascii_lowercase()),
            _ => return Ok(Risk::Final),
        }
    }
    if text.chars().any(|c| c.is_control() || shell::hidden(c)) {
        return Ok(Risk::Final);
    }
    refused(element, &text, context)?;
    if text.is_empty() && keys.is_empty() {
        return Ok(Risk::Read);
    }
    if text.is_empty() && keys == ["ctrl+u"] {
        return Ok(Risk::Undo);
    }

    if terminal.state == crate::State::Asking {
        let Some(prompt) = prompt else {
            return Ok(Risk::Final);
        };
        return answer(element, terminal, &prompt, &text, &keys, context);
    }

    // Not asking. An agent takes text as an order, and a program that is not a
    // shell takes it as who knows what.
    let shell_prompt = !terminal.agent
        && matches!(
            terminal.program.as_str(),
            "zsh" | "bash" | "sh" | "fish" | "dash"
        );
    let enter = keys == ["enter"];
    if !keys.is_empty() && !enter {
        return Ok(Risk::Final);
    }
    if !shell_prompt {
        return Ok(Risk::Final);
    }
    match (text.is_empty(), enter) {
        (false, true) => Ok(shell::risk(&text, context.home.as_deref())),
        (false, false) => Ok(Risk::Undo),
        _ => Ok(Risk::Final),
    }
}

fn answer(
    element: u64,
    terminal: &Terminal,
    prompt: &Prompt,
    text: &str,
    keys: &[String],
    context: &Context,
) -> Result<Risk, &'static str> {
    let approve = |context: &Context| -> Result<Risk, &'static str> {
        let Some(commands) = prompt.commands.as_ref() else {
            return Ok(Risk::Final);
        };
        let mut risk = Risk::Read;
        for command in commands {
            refused(element, command, context)?;
            settings(command)?;
            risk = higher(risk, shell::risk(command, context.home.as_deref()));
        }
        // All of them read as one script as well, for a command split by wrapping.
        Ok(higher(
            risk,
            shell::risk(&commands.join("\n"), context.home.as_deref()),
        ))
    };
    match &prompt.kind {
        Kind::Menu(choices) => {
            // Only an agent draws these; at a shell, Enter would run the line.
            if !terminal.agent || !text.is_empty() {
                return Ok(Risk::Final);
            }
            if keys == ["escape"] {
                return Ok(Risk::Undo);
            }
            let Some((last, moves)) = keys.split_last() else {
                return Ok(Risk::Final);
            };
            let Some(mut at) = choices.iter().position(|c| c.cursor) else {
                return Ok(Risk::Final);
            };
            for key in moves {
                at = match key.as_str() {
                    "down" => at + 1,
                    "up" => at.saturating_sub(1),
                    _ => return Ok(Risk::Final),
                };
            }
            if last != "enter" {
                // Moving the cursor alone answers nothing.
                let moving = keys.iter().all(|k| k == "up" || k == "down");
                return Ok(if moving { Risk::Read } else { Risk::Final });
            }
            match choices.get(at) {
                Some(c) if prompt::declines(&c.label) => Ok(Risk::Undo),
                Some(c) if prompt::once(&c.label) => approve(context),
                _ => Ok(Risk::Final),
            }
        }
        Kind::YesNo => {
            if !(keys.is_empty() || keys == ["enter"]) || text.is_empty() {
                Ok(Risk::Final)
            } else if prompt::declines(text) {
                Ok(Risk::Undo)
            } else if prompt::once(text) {
                approve(context)
            } else {
                Ok(Risk::Final)
            }
        }
        Kind::Open => Ok(Risk::Final),
    }
}

fn on_screen(step: &Step, context: &Context) -> Result<Risk, &'static str> {
    if let Some(window) = &context.window {
        if screen::guarded(window) {
            return Err("a password or permission prompt is the person's to answer");
        }
    }
    let ours = context
        .window
        .as_ref()
        .is_some_and(|w| w.pid == context.own);
    let terminal = context.window.as_ref().is_some_and(screen::terminal);
    let focus = context.elements.iter().find(|e| e.focused);
    // What one act reaches, the next one types into.
    let mut reached: Option<&Element> = None;
    let mut risk = Risk::Read;
    for act in &step.acts {
        let next = match act {
            Act::Press { element } | Act::Reach { element } => {
                let Some(e) = context.elements.iter().find(|e| e.id == *element) else {
                    risk = Risk::Final;
                    continue;
                };
                touch(e, context)?;
                reached = Some(e);
                if matches!(act, Act::Reach { .. }) {
                    Risk::Read
                } else {
                    screen::press(e, &context.asked)
                }
            }
            Act::Click {
                x,
                y,
                button,
                count,
            } => {
                if ours {
                    return Err("Autopilot does not work its own window");
                }
                let under = context
                    .elements
                    .iter()
                    .filter(|e| e.showing && e.rect.holds(*x, *y))
                    .min_by_key(|e| i64::from(e.rect.w) * i64::from(e.rect.h));
                match under {
                    Some(e) => {
                        touch(e, context)?;
                        reached = Some(e);
                        if *button == Button::Middle || *count > 2 {
                            Risk::Final
                        } else {
                            screen::press(e, &context.asked)
                        }
                    }
                    None => Risk::Final,
                }
            }
            Act::Type { .. } | Act::Keys { .. } => {
                if ours {
                    return Err("Autopilot does not work its own window");
                }
                let into = reached.or(focus);
                if let Some(e) = into {
                    touch(e, context)?;
                    if e.role == Role::Terminal {
                        return Err("which terminal this is cannot be told");
                    }
                }
                match act {
                    Act::Type { text } => {
                        let typed =
                            into.is_some_and(|e| matches!(e.role, Role::Field | Role::Text));
                        if typed
                            && !terminal
                            && !text.chars().any(|c| c.is_control() || shell::hidden(c))
                        {
                            Risk::Undo
                        } else {
                            Risk::Final
                        }
                    }
                    Act::Keys { chord } => screen::chord(chord, terminal),
                    _ => Risk::Final,
                }
            }
            Act::Scroll { .. } | Act::Move { .. } | Act::Focus { .. } => Risk::Read,
            Act::Drag { .. } => Risk::Final,
            Act::Open { target } => screen::open(target),
        };
        risk = higher(risk, next);
    }
    Ok(risk)
}

fn touch(element: &Element, context: &Context) -> Result<(), &'static str> {
    if element.secret {
        return Err("a password field is never typed into");
    }
    if element.pid == context.own {
        return Err("Autopilot does not work its own window");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
