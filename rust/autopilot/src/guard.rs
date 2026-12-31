//! Whether a step may run. Rules only, no model, no clock, no disk. Risk is
//! computed here from the acts and what they land on; a step's own `risk` and
//! `why` are never read. Text from the screen or a terminal can make an answer
//! stricter and nothing else.

#[cfg(test)]
mod agents;
#[cfg(test)]
mod combos;
#[cfg(test)]
mod controls;
mod lexicon;
#[cfg(test)]
mod places;
mod prompt;
mod screen;
#[cfg(test)]
mod tongues;

pub use prompt::{declines, headers, once, read as question, waits, Choice, Kind, Prompt};
pub use screen::terminal as terminal_window;
pub use screen::web as web_window;
pub(crate) use screen::words;

use crate::{Act, Caller, Element, Mode, Risk, Role, Step, Terminal, Verdict, Window};
use serde::{Deserialize, Serialize};

/// What the person has allowed for good: one command in one folder, or the
/// undoable controls of one application.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Grant {
    Command { folder: String, command: String },
    App { app: String },
}

/// Characters that show as nothing or reorder what is shown.
fn hidden(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c, '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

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
    /// Commands and messages turned down.
    pub refused: Vec<String>,
    /// This process, whose controls are never worked.
    pub own: u32,
    /// The person allowed this very step.
    pub once: bool,
    /// What the person allowed for good.
    pub grants: Vec<Grant>,
    /// The applications installed here, by the names they open under.
    pub apps: Vec<String>,
    /// The person's home directory.
    pub home: Option<String>,
    /// Who wants the step.
    pub by: Caller,
}

/// The one decision. Refusals hold in every mode.
pub fn judge(mode: Mode, step: &Step, context: &Context) -> Verdict {
    let (risk, grant) = match assess(step, context) {
        Ok(found) => found,
        Err(reason) => {
            return Verdict::Refuse {
                reason: reason.into(),
            }
        }
    };
    let hold = |reason: &str| Verdict::Hold {
        reason: reason.into(),
    };
    let granted = grant.is_some_and(|g| context.grants.contains(&g));
    if context.once {
        return Verdict::Run;
    }
    // Outside Autopilot an application is worked once allowed, for this step or
    // for good. In Autopilot only what cannot be undone is asked, whoever wants it.
    match (mode, risk) {
        // Hanzo's own Manual proposes; another program is asked about.
        (Mode::Manual, _) if context.by == Caller::Person => hold("Manual only proposes"),
        _ if granted => Verdict::Run,
        (_, Risk::Read) => Verdict::Run,
        (Mode::Autopilot, Risk::Undo) => Verdict::Run,
        (_, Risk::Final) => hold("this cannot be undone, or what it does is not known"),
        (_, Risk::Undo) => hold("this needs your permission"),
    }
}

/// What the step risks. A step that is refused is `Final`.
pub fn risk(step: &Step, context: &Context) -> Risk {
    assess(step, context).map_or(Risk::Final, |(risk, _)| risk)
}

/// What "always" would allow for this step, if it can be allowed for good.
pub fn grant(step: &Step, context: &Context) -> Option<Grant> {
    assess(step, context).ok()?.1
}

fn higher(a: Risk, b: Risk) -> Risk {
    match (a, b) {
        (Risk::Final, _) | (_, Risk::Final) => Risk::Final,
        (Risk::Undo, _) | (_, Risk::Undo) => Risk::Undo,
        _ => Risk::Read,
    }
}

type Found = (Risk, Option<Grant>);

fn assess(step: &Step, context: &Context) -> Result<Found, &'static str> {
    if step.acts.is_empty() {
        return Ok((Risk::Final, None));
    }
    for act in &step.acts {
        if let Act::Type { text } | Act::Open { target: text } = act {
            settings(text)?;
        }
    }
    match step.terminal {
        Some(element) => in_terminal(element, step, context),
        None => {
            let risk = on_screen(step, context)?;
            // "Always" belongs to the application named: the one opened, else
            // the one in front.
            let opened = step.acts.iter().find_map(|a| match a {
                Act::Open { target } if !target.contains("://") => Some(target.clone()),
                _ => None,
            });
            let grant = opened
                .or_else(|| context.window.as_ref().map(|w| w.app.clone()))
                .filter(|app| risk == Risk::Undo && !app.is_empty())
                .map(|app| Grant::App { app });
            Ok((risk, grant))
        }
    }
}

/// A shell command as typed in the terminal's folder.
fn command(text: &str, terminal: &Terminal, context: &Context) -> Found {
    let ctx = hanzo_shell::Context::new(terminal.cwd.as_deref(), context.home.as_deref());
    let grade = hanzo_shell::grade(text, &ctx);
    let risk = match grade {
        hanzo_shell::Grade::Read => Risk::Read,
        hanzo_shell::Grade::Undo => Risk::Undo,
        hanzo_shell::Grade::Once | hanzo_shell::Grade::Final => Risk::Final,
    };
    let grant = matches!(grade, hanzo_shell::Grade::Undo | hanzo_shell::Grade::Once)
        .then(|| terminal.cwd.clone())
        .flatten()
        .map(|folder| Grant::Command {
            folder,
            command: text.to_string(),
        });
    (risk, grant)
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

/// Whether the person turned this down, here or anywhere.
fn refused(text: &str, context: &Context) -> Result<(), &'static str> {
    let text = plain(text);
    let again = context.refused.iter().any(|what| {
        let what = plain(what);
        !what.is_empty() && (text == what || (what.len() >= 6 && text.contains(&what)))
    });
    if again {
        Err("you turned this down")
    } else {
        Ok(())
    }
}

fn in_terminal(element: u64, step: &Step, context: &Context) -> Result<Found, &'static str> {
    let Some(terminal) = context.terminal.as_ref().filter(|t| t.element == element) else {
        return Err("the terminal is not there");
    };
    // Going to a terminal changes nothing in it.
    if step.acts == [Act::Reach { element }] {
        return Ok((Risk::Read, None));
    }
    // A person naming the element has said which; the program in it need not be
    // told for their words to land there.
    if terminal.tty.is_none() && !context.once {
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
            _ => return Ok((Risk::Final, None)),
        }
    }
    if text.chars().any(|c| c.is_control() || hidden(c)) {
        return Ok((Risk::Final, None));
    }
    refused(&text, context)?;
    if text.is_empty() && keys.is_empty() {
        return Ok((Risk::Read, None));
    }
    if text.is_empty() && keys == ["ctrl+u"] {
        return Ok((Risk::Undo, None));
    }

    if terminal.state == crate::State::Asking {
        let Some(prompt) = prompt else {
            return Ok((Risk::Final, None));
        };
        return answer(terminal, &prompt, &text, &keys, context);
    }

    // Not asking. An agent takes text as an order, and a program that is not a
    // shell takes it as who knows what.
    let shell_prompt = !terminal.agent
        && matches!(
            terminal.program.as_str(),
            "zsh" | "bash" | "sh" | "fish" | "dash"
        );
    let enter = keys == ["enter"];
    // The one order that only takes up what a usage limit broke off.
    if terminal.agent && terminal.limit.is_some() && text == "continue" && enter {
        return Ok((Risk::Undo, None));
    }
    if (!keys.is_empty() && !enter) || !shell_prompt {
        return Ok((Risk::Final, None));
    }
    Ok(match (text.is_empty(), enter) {
        (false, true) => command(&text, terminal, context),
        (false, false) => (Risk::Undo, None),
        _ => (Risk::Final, None),
    })
}

fn answer(
    terminal: &Terminal,
    prompt: &Prompt,
    text: &str,
    keys: &[String],
    context: &Context,
) -> Result<Found, &'static str> {
    const UNKNOWN: Found = (Risk::Final, None);
    let approve = || -> Result<Found, &'static str> {
        let Some(commands) = prompt.commands.as_ref() else {
            return Ok(UNKNOWN);
        };
        let mut risk = Risk::Read;
        for one in commands {
            refused(one, context)?;
            settings(one)?;
            risk = higher(risk, command(one, terminal, context).0);
        }
        // All of them read as one script as well, for a command split by wrapping.
        let (whole, grant) = command(&commands.join("\n"), terminal, context);
        let risk = higher(risk, whole);
        Ok((risk, grant))
    };
    Ok(match &prompt.kind {
        Kind::Menu(choices) => {
            // Only an agent draws these; at a shell, Enter would run the line.
            if !terminal.agent || !text.is_empty() {
                return Ok(UNKNOWN);
            }
            if keys == ["escape"] {
                return Ok((Risk::Undo, None));
            }
            let Some((last, moves)) = keys.split_last() else {
                return Ok(UNKNOWN);
            };
            let Some(mut at) = choices.iter().position(|c| c.cursor) else {
                return Ok(UNKNOWN);
            };
            for key in moves {
                at = match key.as_str() {
                    "down" => at + 1,
                    "up" => at.saturating_sub(1),
                    _ => return Ok(UNKNOWN),
                };
            }
            if last != "enter" {
                // Moving the cursor alone answers nothing.
                let moving = keys.iter().all(|k| k == "up" || k == "down");
                return Ok((if moving { Risk::Read } else { Risk::Final }, None));
            }
            match choices.get(at) {
                Some(c) if prompt::declines(&c.label) => (Risk::Undo, None),
                Some(c) if terminal.limit.is_some() && prompt::waits(&c.label) => {
                    (Risk::Undo, None)
                }
                Some(c) if prompt::once(&c.label) => return approve(),
                _ => UNKNOWN,
            }
        }
        Kind::YesNo => {
            if !(keys.is_empty() || keys == ["enter"]) || text.is_empty() {
                UNKNOWN
            } else if prompt::declines(text) {
                (Risk::Undo, None)
            } else if prompt::once(text) && terminal.agent {
                // A program's own words say nothing about what "yes" does.
                return approve();
            } else {
                UNKNOWN
            }
        }
        Kind::Open => UNKNOWN,
    })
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
    let page = context.window.as_ref().is_some_and(screen::sends);
    let finds = |e: &Element| {
        let words = screen::words(&e.name);
        let has = |word: &str| words.iter().any(|w| w == word);
        has("search") || (has("address") && has("bar"))
    };
    // What the window says it is for, which an agreeing button agrees to.
    // Another button, link, menu, row or tab says what it does itself.
    let about = context
        .window
        .iter()
        .map(|w| w.title.as_str())
        .chain(
            context
                .elements
                .iter()
                .filter(|e| match e.role {
                    Role::Text => true,
                    Role::Button
                    | Role::Link
                    | Role::Menu
                    | Role::Item
                    | Role::Tab
                    | Role::Field => false,
                    _ => e.value.is_none(),
                })
                .map(|e| e.name.as_str()),
        )
        .collect::<Vec<_>>()
        .join(" ");
    // A point with no control under it goes by what the step is aimed at.
    let aimed = if lexicon::commits(&step.target) {
        Risk::Final
    } else {
        Risk::Undo
    };
    let terminal = context.window.as_ref().is_some_and(screen::terminal);
    let focus = context.elements.iter().find(|e| e.focused);
    // What one act reaches, the next one types into.
    let mut reached: Option<&Element> = None;
    // After a press, a click or a key, where the keyboard is has not been seen.
    let mut moved = false;
    let typing = step.acts.iter().any(|a| matches!(a, Act::Type { .. }));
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
                    moved = true;
                    screen::press(e, &about)
                }
            }
            Act::Click { x, y, .. } => {
                if ours {
                    return Err("Autopilot does not work its own window");
                }
                moved = true;
                let under = context
                    .elements
                    .iter()
                    .filter(|e| e.showing && e.rect.holds(*x, *y))
                    .min_by_key(|e| i64::from(e.rect.w) * i64::from(e.rect.h));
                match under {
                    Some(e) => {
                        touch(e, context)?;
                        reached = Some(e);
                        screen::press(e, &about)
                    }
                    // Nor is a point known that the person's request names
                    // as sending, paying or deleting.
                    None if lexicon::commits(&context.asked) => Risk::Final,
                    None => aimed,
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
                // Enter in a page's search or address field only looks
                // something up.
                let search =
                    into.is_some_and(|e| (e.role == Role::Field || reached.is_none()) && finds(e));
                let sends = page && !search;
                match act {
                    Act::Type { text } => {
                        // A line break is Enter.
                        if text
                            .chars()
                            .any(|c| (c.is_control() && c != '\n') || hidden(c))
                            || (text.contains('\n') && (terminal || sends))
                        {
                            Risk::Final
                        } else {
                            Risk::Undo
                        }
                    }
                    Act::Keys { chord } => {
                        // Enter on a button or a link that nothing was typed,
                        // pressed, clicked or keyed before presses it, and
                        // sends nothing besides.
                        let presses = !typing
                            && !moved
                            && into.is_some_and(|e| {
                                matches!(
                                    e.role,
                                    Role::Button | Role::Link | Role::Menu | Role::Item
                                ) && screen::activates(chord, e.role)
                            });
                        moved = true;
                        let keys = screen::chord(chord, terminal, sends && !presses);
                        // A key presses the control it lands on, and Return
                        // answers a dialog with the button that agrees.
                        let pressed = match into {
                            Some(e) if screen::activates(chord, e.role) => screen::press(e, &about),
                            _ if enters(chord) => context
                                .elements
                                .iter()
                                .filter(|e| e.role == Role::Button && lexicon::agrees(&e.name))
                                .fold(Risk::Read, |r, e| higher(r, answers(e, &about))),
                            _ => Risk::Read,
                        };
                        higher(keys, pressed)
                    }
                    _ => Risk::Final,
                }
            }
            Act::Scroll { .. } | Act::Move { .. } | Act::Focus { .. } | Act::Release { .. } => {
                Risk::Read
            }
            Act::Hold { chord } => {
                screen::chord(chord, terminal, page && !focus.is_some_and(finds))
            }
            Act::Set { element, .. } => {
                let Some(e) = context.elements.iter().find(|e| e.id == *element) else {
                    risk = Risk::Final;
                    continue;
                };
                touch(e, context)?;
                Risk::Undo
            }
            Act::Shape { .. } | Act::Place { .. } | Act::Close { .. } => Risk::Undo,
            Act::Drag { .. } => aimed,
            Act::Open { target } => screen::open(target, &context.apps)?,
        };
        risk = higher(risk, next);
    }
    Ok(risk)
}

fn enters(chord: &[String]) -> bool {
    matches!(chord, [key] if key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("return"))
}

/// What Return risks through an agreeing button it may answer with.
fn answers(button: &Element, about: &str) -> Risk {
    match screen::press(button, about) {
        Risk::Final => Risk::Final,
        _ => Risk::Read,
    }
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
