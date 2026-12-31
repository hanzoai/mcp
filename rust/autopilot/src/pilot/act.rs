//! Carrying a step out: look again, send one act, see that it happened.

use super::lock;
use super::run::{same, Core, End, Job, NOISY};
use super::view::{front, OURS};
use crate::brain;
use crate::guard::{self, Context, Kind};
use crate::terminals::typed;
use crate::{Act, Element, Rect, Risk, Role, State, Verdict, Window};
use anyhow::{anyhow, bail, Result};
use hanzo_computer::Shot;
use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Input this close before a request is the person pressing Enter on it.
const GRACE: Duration = Duration::from_millis(300);
/// How long without a change before changed text has settled.
const HOLDS: Duration = Duration::from_millis(30);
/// Between looks where no change is reported.
const AGAIN: Duration = Duration::from_millis(40);
/// How long a scroll has to show before the page counts as at its end.
const END: Duration = Duration::from_millis(250);
/// The glow at the end of a page has faded by now.
const GLOW: Duration = Duration::from_millis(1000);

/// An act that was sent and not seen to do what it was for.
pub(super) enum Vain {
    /// Nothing changed.
    Unchanged,
    /// A scroll that showed nothing new.
    Still,
    /// What was to open, by name.
    Unopened(String),
    /// Something changed, and not what had to.
    Differs,
}

impl fmt::Display for Vain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Vain::Unchanged => f.write_str("nothing changed, so it is not counted as done"),
            Vain::Still => f.write_str("nothing moved: already at the end"),
            Vain::Unopened(target) => write!(f, "{target} did not open"),
            Vain::Differs => {
                f.write_str("what was asked for is not there, so it is not counted as done")
            }
        }
    }
}

/// What a look must show, beyond a change, for an act to have worked.
enum Expect {
    /// A window or a control that was not among these.
    Opens(HashSet<u64>),
    /// The box no longer stands as it did.
    Flips(u64, bool),
    /// The field holds the text, in any case of letter.
    Holds(u64, String),
}

/// The windows open and the controls showing.
fn present<'a>(windows: &'a [Window], controls: &'a [Element]) -> impl Iterator<Item = u64> + 'a {
    let showing = controls.iter().filter(|e| e.showing).map(|e| e.id);
    windows.iter().map(|w| w.id).chain(showing)
}

/// Whether the look shows it. A control that is gone says nothing against it.
fn met(want: &Expect, windows: &[Window], controls: &[Element]) -> bool {
    match want {
        Expect::Opens(had) => present(windows, controls).any(|id| !had.contains(&id)),
        Expect::Flips(element, was) => controls
            .iter()
            .all(|e| e.id != *element || e.on != Some(*was)),
        Expect::Holds(element, text) => controls.iter().filter(|e| e.id == *element).all(|e| {
            let held = e.value.as_deref();
            held.is_none_or(|v| v.to_lowercase().contains(text))
        }),
    }
}

/// The widest change a blinking caret makes, in pixels.
const CARET: usize = 6;

/// How many pixels differ inside the margins, and how wide a span they cover.
fn change(a: &Shot, b: &Shot, side: usize, top: usize) -> (usize, usize) {
    let w = a.w as usize;
    let (mut count, mut left, mut right) = (0, w, 0);
    for row in top..a.h as usize - top {
        let across = (row * w + side) * 4..(row * w + w - side) * 4;
        let (ours, theirs) = (&a.rgba[across.clone()], &b.rgba[across]);
        let pairs = ours.as_chunks::<4>().0.iter().zip(theirs.as_chunks().0);
        for (at, _) in pairs.enumerate().filter(|(_, (x, y))| x != y) {
            count += 1;
            left = left.min(at);
            right = right.max(at + 1);
        }
    }
    (count, right.saturating_sub(left))
}

/// More than one pixel in a thousand differs away from the edges, where scroll
/// bars and overshoot glows come and go.
fn scrolled(a: &Shot, b: &Shot) -> bool {
    let (w, h) = (a.w as usize, a.h as usize);
    (a.w, a.h) != (b.w, b.h) || change(a, b, w / 16, h / 16).0 * 1000 > w * h
}

/// The rows that differ make up a quarter of the window: a page that moved, not
/// a glow along its edge or a scroll bar beside it.
fn broad(a: &Shot, b: &Shot) -> bool {
    let (w, h) = (a.w as usize, a.h as usize);
    if (a.w, a.h) != (b.w, b.h) {
        return true;
    }
    let differs = |at: &usize| {
        let row = at * w * 4..(at + 1) * w * 4;
        let (ours, theirs) = (&a.rgba[row.clone()], &b.rgba[row]);
        let pairs = ours.as_chunks::<4>().0.iter().zip(theirs.as_chunks().0);
        pairs.filter(|(x, y)| x != y).count() * 32 > w
    };
    (0..h).filter(differs).count() * 4 > h
}

/// Something wider than a caret differs, anywhere in the window.
fn written(a: &Shot, b: &Shot) -> bool {
    (a.w, a.h) != (b.w, b.h) || change(a, b, 0, 0).1 > CARET
}

/// Whether a terminal's step works a control beside the terminal, such as its
/// find box. What it does is then seen in the window, not the terminal's text.
fn beside(job: &Job) -> bool {
    job.step.terminal.is_some_and(|terminal| {
        job.step
            .acts
            .iter()
            .any(|a| matches!(a, Act::Press { element } if *element != terminal))
    })
}

/// Whether the control empties what is shown, which may be empty already.
fn clears(job: &Job, element: u64) -> bool {
    let named = |e: &Element| e.name.trim().eq_ignore_ascii_case("clear");
    let mut all = job.seen.elements.iter();
    all.any(|e| e.id == element && named(e))
}

/// How much of a terminal is read.
pub(super) const DEEP: usize = 8000;

pub(super) enum Sent {
    Yes,
    Person,
    Stopped,
    Vain(Vain),
}

fn cursor(question: &Option<String>) -> Option<usize> {
    match guard::question(question.as_deref()?).kind {
        Kind::Menu(choices) => choices.iter().position(|c| c.cursor),
        _ => None,
    }
}

/// Where the cursor stands after the arrows among `acts`.
fn shift(from: usize, acts: &[Act]) -> usize {
    acts.iter().fold(from, |at, act| match act {
        Act::Keys { chord } if chord == &["down"] => at + 1,
        Act::Keys { chord } if chord == &["up"] => at.saturating_sub(1),
        _ => at,
    })
}

/// A line without the box around it.
fn inner(line: &str) -> &str {
    line.trim()
        .trim_matches(|c| matches!(c, '│' | '┃' | '║'))
        .trim()
}

/// Whether the last line waits for input and holds none.
pub(super) fn empty_line(text: &str, shell: bool) -> bool {
    let last = text
        .lines()
        .map(inner)
        .rfind(|l| !l.is_empty())
        .unwrap_or("");
    if shell {
        typed(last) == Some("")
    } else {
        last.ends_with([']', ')', ':', '?'])
    }
}

/// Whether the one thing that changed between `before` and `after` is `text`
/// standing alone on an input line.
pub(super) fn appeared(before: &str, after: &str, text: &str, shell: bool) -> bool {
    let rows = |s: &str| {
        let mut rows: Vec<String> = s.lines().map(|l| inner(l).to_string()).collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    };
    let (before, after) = (rows(before), rows(after));
    if before.len() != after.len() {
        return false;
    }
    let changed: Vec<usize> = (0..after.len())
        .filter(|&i| before[i] != after[i])
        .collect();
    let &[at] = changed.as_slice() else {
        return false;
    };
    let (was, now) = (before[at].as_str(), after[at].as_str());
    let appended = now
        .strip_prefix(was)
        .is_some_and(|added| added == text || added == format!(" {text}"));
    let empty = if shell {
        typed(was) == Some("")
    } else {
        was.ends_with([']', ')', ':', '?', '>', '›', '❯'])
    };
    // A box with a placeholder shows the text alone after its marker.
    let alone = !shell
        && now
            .strip_prefix(['>', '›', '❯'])
            .is_some_and(|rest| rest.trim() == text)
        && was.starts_with(['>', '›', '❯']);
    (empty && appended) || alone
}

impl Core {
    /// Whether the person has touched the computer since `since`.
    fn person(&mut self, since: Instant) -> Result<bool> {
        let idle = self
            .parts
            .native
            .idle()
            .map_err(|e| anyhow!("whether you are using the computer cannot be told: {e}"))?;
        Ok(idle < since.elapsed().saturating_sub(GRACE))
    }

    /// Sends one act. Text goes a character at a time, so Stop, a change of
    /// mode and the person's own typing all end it between two of them.
    fn send(&mut self, job: &Job, act: &Act, context: &Context) -> Result<Sent> {
        let Act::Type { text } = act else {
            return self.one(job, act, context);
        };
        for (at, c) in text.chars().enumerate() {
            match self.one(job, &Act::Type { text: c.into() }, context)? {
                Sent::Yes => {}
                Sent::Person if at > 0 => {
                    bail!("you took over partway through the typing; the rest was not typed")
                }
                other => return Ok(other),
            }
        }
        Ok(Sent::Yes)
    }

    /// Sends one event, unless stopped, the mode no longer allows it, or the
    /// person took over. The check and the send are one under the gate.
    fn one(&mut self, job: &Job, act: &Act, context: &Context) -> Result<Sent> {
        let shared = self.shared.clone();
        // While the system's question is up nothing is sent, so no act can
        // press its buttons.
        while shared.asking.load(Ordering::SeqCst) && self.live(job.epoch) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _gate = lock(&shared.gate);
        if !self.live(job.epoch) || lock(&shared.halted).contains(&job.goal) {
            return Ok(Sent::Stopped);
        }
        if self.mode() < job.mode {
            bail!("no longer allowed: the mode was lowered");
        }
        match guard::judge(self.mode(), &job.step, context) {
            Verdict::Run => {}
            Verdict::Hold { reason } | Verdict::Refuse { reason } => {
                bail!("no longer allowed: {reason}")
            }
        }
        if self.person(job.since)? {
            return Ok(Sent::Person);
        }
        self.parts.native.act(act)?;
        Ok(Sent::Yes)
    }

    /// Looks again before an act: the same terminal at the same question, or the
    /// same window with the same control.
    fn again(&mut self, job: &Job, act: &Act, typing: bool) -> Result<Context> {
        if let Some(seen) = &job.seen.terminal {
            let terminals = self.scan()?;
            let Some(now) = terminals.iter().find(|t| t.element == seen.element) else {
                bail!("the terminal is gone");
            };
            if now.tty != seen.tty || now.own != seen.own || now.program != seen.program {
                bail!("the terminal now runs something else");
            }
            // Once text is typed the question's line holds it; reading it back covers that.
            if !typing && same(&now.question) != same(&seen.question) {
                bail!("the question changed; nothing was sent");
            }
            // The cursor must be where the step's remaining keys expect it.
            if !typing && job.done > 0 {
                let moved = job.step.acts[..job.done]
                    .iter()
                    .filter(|a| matches!(a, Act::Keys { .. }))
                    .count();
                if moved > 0
                    && cursor(&now.question)
                        != cursor(&seen.question).map(|c| shift(c, &job.step.acts[..job.done]))
                {
                    bail!("the cursor is not where it was put; nothing was chosen");
                }
            }
            return self.context(&job.step.acts, Some(seen), &job.asked, job.once, &job.by);
        }
        let context = self.context(&job.step.acts, None, &job.asked, job.once, &job.by)?;
        let window = context.window.as_ref().map(|w| w.id);
        let opens = job
            .step
            .acts
            .iter()
            .any(|a| matches!(a, Act::Open { .. } | Act::Focus { .. }));
        if !opens && window != job.seen.window {
            bail!("another window is in front now; nothing was sent");
        }
        if let Act::Press { element } | Act::Reach { element } = act {
            let was = job.seen.elements.iter().find(|e| e.id == *element);
            let is = context.elements.iter().find(|e| e.id == *element);
            match (was, is) {
                (Some(a), Some(b))
                    if a.name == b.name
                        && a.role == b.role
                        && a.window == b.window
                        && b.enabled
                        && (b.showing || !a.showing) => {}
                _ => bail!("the control is no longer there as it was"),
            }
        }
        if matches!(act, Act::Type { .. } | Act::Keys { .. }) && job.done == 0 {
            let focus = |e: &[Element]| e.iter().find(|e| e.focused).map(|e| e.id);
            if focus(&context.elements) != focus(&job.seen.elements) {
                bail!("the keyboard is somewhere else now; nothing was sent");
            }
        }
        Ok(context)
    }

    /// What the step could change, to see whether it did.
    fn picture(&mut self, job: &Job) -> Result<String> {
        let native = &mut self.parts.native;
        if let Some(t) = job.seen.terminal.as_ref().filter(|_| !beside(job)) {
            return native.text(t.element, DEEP);
        }
        let windows = native.windows()?;
        let tree = native.look(None).ok();
        // Typing changes a field's text, which the controls may not carry.
        let text = tree
            .as_ref()
            .and_then(|t| t.elements.iter().find(|e| e.focused && !e.secret))
            .and_then(|e| native.text(e.id, DEEP).ok());
        Ok(format!("{windows:?}{tree:?}{text:?}"))
    }

    /// Waits for the screen to differ from `before`, and with `still` for it
    /// to hold. The platform's change events wake it; `None` when the time is up.
    fn settle(
        &mut self,
        job: &Job,
        before: &str,
        limit: Duration,
        still: bool,
    ) -> Result<Option<String>> {
        let start = Instant::now();
        let mut last: Option<String> = None;
        loop {
            let now = self.picture(job)?;
            if now != before {
                if !still || last.as_ref() == Some(&now) || start.elapsed() >= limit {
                    return Ok(Some(now));
                }
                last = Some(now);
            }
            if start.elapsed() >= limit || !self.live(job.epoch) {
                return Ok(last);
            }
            // A change of text holds once nothing more is reported for a moment.
            let pause = if last.is_some() { HOLDS } else { AGAIN };
            self.parts.native.wait(pause)?;
        }
    }

    /// Whether the window comes to look different from `before`, as `differs`
    /// judges it, and holds so: at once where `sure`, else for as long as a glow
    /// lasts. Or, with `read`, its controls come to say something else than they
    /// did.
    #[allow(clippy::too_many_arguments)]
    fn shown(
        &mut self,
        job: &Job,
        rect: Option<Rect>,
        before: &Shot,
        limit: Duration,
        differs: fn(&Shot, &Shot) -> bool,
        sure: fn(&Shot, &Shot) -> bool,
        read: Option<&str>,
    ) -> Result<bool> {
        let start = Instant::now();
        // A picture still changing may yet come back to what it was, as the end
        // of a list does when pushed: it is watched until it holds.
        let most = self.pace.settle.max(limit);
        let mut last: Option<Shot> = None;
        let mut changed = start;
        loop {
            // The picture is looked at first: it needs no walk.
            if let Some(read) = read.filter(|_| last.is_some()) {
                if self.picture(job)? != read {
                    return Ok(true);
                }
            }
            let now = self.parts.native.shot(rect)?;
            if last.as_ref().is_none_or(|prev| differs(prev, &now)) {
                changed = Instant::now();
            }
            // What holds still is compared: a glow at the end of a page fades.
            let held =
                last.as_ref().is_some_and(|prev| !differs(prev, &now)) && changed.elapsed() >= HOLDS;
            let other = differs(before, &now);
            let waited = start.elapsed();
            let over = waited >= if other { most } else { limit } || !self.live(job.epoch);
            if held && other && (waited >= GLOW || sure(before, &now)) || over {
                return Ok(other);
            }
            // Unchanged so far may only mean not yet drawn.
            last = Some(now);
            self.parts.native.wait(HOLDS)?;
        }
    }

    /// Whether no control that holds the keyboard says what is in it.
    fn blind(&mut self) -> bool {
        self.parts
            .native
            .look(None)
            .is_ok_and(|t| !t.elements.iter().any(|e| e.focused && e.value.is_some()))
    }

    /// Whether another window lies over the middle of `rect`, where its picture
    /// would be that window's.
    fn hidden(&mut self, rect: Option<Rect>, ours: Option<u64>) -> Result<bool> {
        let (Some(rect), Some(ours)) = (rect, ours) else {
            return Ok(false);
        };
        let (x, y) = rect.center();
        Ok(self.covering(x, y, ours)?.is_some())
    }

    /// The window in front.
    fn front_window(&mut self) -> Result<Option<u64>> {
        Ok(front(&self.parts.native.windows()?).map(|w| w.id))
    }

    /// Waits until the window has the keyboard.
    fn came(&mut self, window: u64) -> Result<()> {
        let start = Instant::now();
        let here = |w: &Window| w.id == window && w.focused;
        while !self.parts.native.windows()?.iter().any(here) {
            if start.elapsed() >= self.pace.settle {
                bail!("the window did not come to the front");
            }
            self.parts.native.wait(Duration::from_millis(10))?;
        }
        Ok(())
    }

    /// Gives the keyboard to the window in front where Hanzo's own has it, before
    /// a step that types, clicks or scrolls there. Whether it did: what is
    /// focused shows only now, so the step is then chosen again.
    pub(super) fn yields(&mut self, job: &Job, context: &Context) -> Result<bool> {
        let direct = |a: &Act| {
            matches!(
                a,
                Act::Type { .. }
                    | Act::Keys { .. }
                    | Act::Hold { .. }
                    | Act::Click { .. }
                    | Act::Move { .. }
                    | Act::Drag { .. }
                    | Act::Scroll { .. }
            )
        };
        let Some(window) = context.window.as_ref().filter(|w| !w.focused) else {
            return Ok(false);
        };
        if job.step.terminal.is_some() || !job.step.acts.iter().any(direct) {
            return Ok(false);
        }
        let window = window.id;
        match self.one(job, &Act::Focus { window }, context)? {
            Sent::Yes => self.came(window).map(|()| true),
            _ => Ok(false),
        }
    }

    /// Waits for another window to come to the front, which shows that what
    /// was opened is there. False when none does in time.
    fn arrived(&mut self, job: &Job, front: &Option<u64>) -> bool {
        let start = Instant::now();
        while start.elapsed() < NOISY && self.live(job.epoch) {
            if self.front_window().is_ok_and(|now| now != *front) {
                return true;
            }
            if self.parts.native.wait(AGAIN).is_err() {
                return false;
            }
        }
        false
    }

    /// Waits for a find box to take the keyboard. False when none does in time.
    fn searching(&mut self, job: &Job) -> Result<bool> {
        let had = job.seen.elements.iter().find(|e| e.focused).map(|e| e.id);
        let start = Instant::now();
        loop {
            let (_, controls) = self.sight()?;
            if controls.iter().any(|e| brain::search_box(e, had)) {
                return Ok(true);
            }
            if start.elapsed() >= self.pace.settle || !self.live(job.epoch) {
                return Ok(false);
            }
            self.parts.native.wait(AGAIN)?;
        }
    }

    /// The windows and the front one's controls, as they are now.
    fn sight(&mut self) -> Result<(Vec<Window>, Vec<Element>)> {
        let windows = self.parts.native.windows()?;
        let tree = self.parts.native.look(None).ok();
        Ok((windows, tree.map(|t| t.elements).unwrap_or_default()))
    }

    /// What has to show after the act, where that can be told before it.
    fn expect(&mut self, job: &Job, act: &Act, context: &Context) -> Result<Option<Expect>> {
        Ok(match act {
            // A row on the screen is clicked where another control is pressed.
            Act::Press { .. } | Act::Click { .. } => {
                let pressed = match act {
                    Act::Press { element } => {
                        let mut all = context.elements.iter().chain(&job.seen.elements);
                        all.find(|e| e.id == *element)
                    }
                    Act::Click { x, y, .. } => context
                        .elements
                        .iter()
                        .filter(|e| e.showing && e.rect.holds(*x, *y))
                        .min_by_key(|e| i64::from(e.rect.w) * i64::from(e.rect.h)),
                    _ => None,
                };
                match pressed {
                    // A name ending in an ellipsis asks for more before it
                    // does anything.
                    Some(e) if e.name.ends_with('…') || e.name.ends_with("...") => {
                        let (windows, controls) = self.sight()?;
                        Some(Expect::Opens(present(&windows, &controls).collect()))
                    }
                    Some(e) if e.role == Role::Check => e.on.map(|was| Expect::Flips(e.id, was)),
                    _ => None,
                }
            }
            // A field is read back to its last 500 letters, and drops line breaks.
            Act::Type { text }
                if job.step.terminal.is_none()
                    && text.len() < 500
                    && !text.chars().any(char::is_control) =>
            {
                let mut all = context.elements.iter();
                all.find(|e| e.focused && e.role == Role::Field && !e.secret && e.value.is_some())
                    .map(|e| Expect::Holds(e.id, text.to_lowercase()))
            }
            _ => None,
        })
    }

    /// Waits for a look that shows it. False when none does in time.
    fn shows(&mut self, job: &Job, want: &Expect, limit: Duration) -> Result<bool> {
        let start = Instant::now();
        loop {
            let (windows, controls) = self.sight()?;
            if met(want, &windows, &controls) {
                return Ok(true);
            }
            if start.elapsed() >= limit || !self.live(job.epoch) {
                return Ok(false);
            }
            self.parts.native.wait(AGAIN)?;
        }
    }

    /// The window's picture once the pointer's arrival has been drawn, so that
    /// what lights up under it is not taken for the page moving.
    fn rested(&mut self, rect: Option<Rect>, limit: Duration) -> Result<Shot> {
        let start = Instant::now();
        let mut last = self.parts.native.shot(rect)?;
        loop {
            self.parts.native.wait(HOLDS)?;
            let now = self.parts.native.shot(rect)?;
            let waited = start.elapsed();
            if waited >= HOLDS && !scrolled(&last, &now) || waited >= limit {
                return Ok(now);
            }
            last = now;
        }
    }

    /// Whether what the act was for is so although nothing changed: the text
    /// is what the field holds, or the application is the one in front.
    fn already(&mut self, act: &Act) -> Result<bool> {
        let native = &mut self.parts.native;
        Ok(match act {
            Act::Type { text } => native
                .look(None)?
                .elements
                .iter()
                .any(|e| e.focused && !e.secret && e.value.as_deref() == Some(text.as_str())),
            Act::Open { target } => native
                .windows()?
                .iter()
                .any(|w| w.focused && w.app.eq_ignore_ascii_case(target)),
            _ => false,
        })
    }

    /// A press or a click goes to the window it was meant for. One of another
    /// application over the point is brought behind; where it stays, nothing
    /// is sent.
    fn uncover(&mut self, job: &Job, act: &Act, context: &Context) -> Result<Sent> {
        let aim = match act {
            Act::Press { element } => context
                .elements
                .iter()
                .find(|e| e.id == *element && e.showing)
                .map(|e| (e.rect.center(), e.window)),
            Act::Click { x, y, .. } => context.window.as_ref().map(|w| ((*x, *y), w.id)),
            _ => None,
        };
        let Some(((x, y), meant)) = aim else {
            return Ok(Sent::Yes);
        };
        let Some(over) = self.covering(x, y, meant)? else {
            return Ok(Sent::Yes);
        };
        // A press goes to the control itself. A place outside its own window is
        // a wrong place, and says nothing of what covers the control.
        let outside = |w: &Window| w.id == meant && !w.rect.holds(x, y);
        if matches!(act, Act::Press { .. }) && self.parts.native.windows()?.iter().any(outside) {
            return Ok(Sent::Yes);
        }
        match self.send(job, &Act::Focus { window: meant }, context)? {
            Sent::Yes => {}
            other => return Ok(other),
        }
        let start = Instant::now();
        while self.covering(x, y, meant)?.is_some() {
            if start.elapsed() >= self.pace.settle {
                bail!("{over} covers it; nothing was sent");
            }
            self.parts.native.wait(AGAIN)?;
        }
        Ok(Sent::Yes)
    }

    /// The application whose window a click at the point would reach, when it
    /// is not the one `meant` belongs to.
    fn covering(&mut self, x: i32, y: i32, meant: u64) -> Result<Option<String>> {
        // Where the platform cannot say what is on top, the point is taken as clear.
        let Ok(Some(top)) = self.parts.native.over(x, y) else {
            return Ok(None);
        };
        if top == meant {
            return Ok(None);
        }
        if top == OURS {
            return Ok(Some("Hanzo".into()));
        }
        let windows = self.parts.native.windows()?;
        let pid = windows.iter().find(|w| w.id == meant).map(|w| w.pid);
        Ok(windows
            .iter()
            .find(|w| w.id == top && Some(w.pid) != pid)
            .map(|w| w.app.clone()))
    }

    pub(super) fn focused(&mut self, element: u64) -> Result<bool> {
        Ok(self
            .parts
            .native
            .terminals()?
            .iter()
            .any(|e| e.id == element && e.focused))
    }

    pub(super) fn run(&mut self, mut job: Job) -> End {
        match self.steps(&mut job) {
            Ok(Sent::Yes) => End::Done(job.detail),
            Ok(Sent::Stopped) => End::Stopped,
            Ok(Sent::Vain(vain)) => {
                self.stirred = None;
                // What sends, pays or deletes is never tried again, and acts
                // that landed before this one would be sent twice.
                if job.step.risk == Risk::Final {
                    End::Unsure(vain.to_string())
                } else if job.done > 1 {
                    End::Failed(vain.to_string())
                } else {
                    End::Vain(vain)
                }
            }
            Ok(Sent::Person) => {
                // Half-typed text is left as it is: clearing it would fight the person.
                if job.step.acts[..job.done]
                    .iter()
                    .any(|a| matches!(a, Act::Type { .. }))
                    && job.step.terminal.is_some()
                {
                    End::Failed("you took over; the text is typed but Enter was not pressed".into())
                } else {
                    End::Yield(Box::new(job))
                }
            }
            Err(e) => {
                // The request ends here, so no later step waits on this one.
                self.stirred = None;
                let acted = job.step.terminal.is_none() && job.done > 0;
                if e.is::<hanzo_computer::Unsure>() || (job.step.risk == Risk::Final && acted) {
                    End::Unsure(format!("{e:#}"))
                } else {
                    End::Failed(format!("{e:#}"))
                }
            }
        }
    }

    fn steps(&mut self, job: &mut Job) -> Result<Sent> {
        // Terminal text after our typing, which must still stand at Enter.
        let mut typed_as: Option<String> = None;
        while let Some(act) = job.step.acts.get(job.done).cloned() {
            if !self.live(job.epoch) || self.superseded(job.goal) {
                return Ok(Sent::Stopped);
            }
            self.calm();
            if self.shared.leaving.load(Ordering::SeqCst) {
                return Ok(Sent::Stopped);
            }
            if self.person(job.since)? {
                return Ok(Sent::Person);
            }
            let after = job.done.checked_sub(1).map(|at| &job.step.acts[at]);
            if matches!(act, Act::Type { .. })
                && job.step.terminal.is_none()
                && after.is_some_and(|a| brain::finds(a, &job.seen.elements))
                && !self.searching(job)?
            {
                bail!("no find box took the keyboard; nothing was typed");
            }
            let context = self.again(job, &act, typed_as.is_some())?;
            let terminal = job.step.terminal.filter(|_| !beside(job));
            // Text meant for a box beside the terminal never goes into it.
            if let (Some(element), true, Act::Type { .. }) = (job.step.terminal, beside(job), &act)
            {
                if self.focused(element)? {
                    bail!("the terminal still has the keyboard; nothing was typed into it");
                }
            }
            if let (Some(element), Act::Type { .. } | Act::Keys { .. }) = (terminal, &act) {
                if !self.focused(element)? {
                    bail!("the terminal does not have the keyboard; nothing was sent");
                }
            }
            if let Some(expected) = &typed_as {
                if self.picture(job)? != *expected {
                    bail!("the line changed before Enter; it was not pressed");
                }
            }
            let before = self.picture(job)?;
            let prompt = job.seen.terminal.as_ref().filter(|_| !beside(job));
            if let (Some(seen), Act::Type { .. }) = (prompt, &act) {
                // What the person half typed is theirs: nothing is added to it.
                if !seen.agent && !empty_line(&before, seen.state != State::Asking) {
                    bail!("something is already typed there; nothing was sent");
                }
            }
            match self.uncover(job, &act, &context)? {
                Sent::Yes => {}
                other => return Ok(other),
            }
            let window = context.window.as_ref().map(|w| w.rect);
            // Where no control that holds the keyboard says what is in it, nothing
            // reads typing back and the window's picture has to show it.
            let unread = terminal.is_none() && matches!(act, Act::Type { .. }) && self.blind();
            let picture = if let Act::Scroll { x, y, .. } = act {
                match self.send(job, &Act::Move { x, y }, &context)? {
                    Sent::Yes => Some(self.rested(window, END)?),
                    other => return Ok(other),
                }
            } else if unread {
                Some(self.parts.native.shot(window)?)
            } else {
                None
            };
            let want = self.expect(job, &act, &context)?;
            // A page opens in the browser already in front; anything else
            // brings a window of its own there.
            let page = |target: &str| {
                target.contains("://") && context.window.as_ref().is_some_and(brain::browses)
            };
            let front = match &act {
                Act::Open { target } if !page(target) => Some(self.front_window()?),
                _ => None,
            };
            match self.send(job, &act, &context)? {
                Sent::Yes => {
                    job.done += 1;
                    self.stirred = Some(Instant::now());
                }
                other => return Ok(other),
            }
            let limit = if matches!(act, Act::Open { .. }) {
                self.pace.open
            } else {
                self.pace.settle
            };
            match &act {
                Act::Move { .. } | Act::Hold { .. } | Act::Release { .. } => {}
                Act::Focus { window } => {
                    self.came(*window)?;
                    self.stirred = None;
                }
                Act::Reach { element } => {
                    let start = Instant::now();
                    while terminal == Some(*element) && !self.focused(*element)? {
                        if start.elapsed() >= limit {
                            bail!("the terminal did not take the keyboard");
                        }
                        self.parts.native.wait(Duration::from_millis(10))?;
                    }
                    self.stirred = None;
                }
                Act::Type { text } if terminal.is_some() => {
                    let after = self
                        .settle(job, &before, limit, true)?
                        .unwrap_or_else(|| before.clone());
                    let shell = job
                        .seen
                        .terminal
                        .as_ref()
                        .is_some_and(|t| !t.agent && t.state != State::Asking);
                    if !appeared(&before, &after, text, shell) {
                        let clear = Act::Keys {
                            chord: vec!["ctrl".into(), "u".into()],
                        };
                        let cleared = matches!(self.send(job, &clear, &context), Ok(Sent::Yes));
                        bail!(
                            "what appeared was not what was typed; Enter was not pressed{}",
                            if cleared {
                                " and the line was cleared"
                            } else {
                                ""
                            }
                        );
                    }
                    typed_as = Some(after);
                    self.stirred = None;
                }
                Act::Scroll { .. } => {
                    typed_as = None;
                    let Some(picture) = picture else {
                        continue;
                    };
                    // A page that does not move within a moment is at its end.
                    let moved =
                        self.shown(job, window, &picture, END.min(limit), scrolled, broad, None)?;
                    // The wait for it to move was wait enough.
                    self.stirred = None;
                    if !moved {
                        return Ok(Sent::Vain(Vain::Still));
                    }
                    job.detail = "the page moved";
                }
                Act::Type { .. } if unread => {
                    typed_as = None;
                    let Some(picture) = picture else {
                        continue;
                    };
                    let ours = context.window.as_ref().map(|w| w.id);
                    let sure = |_: &Shot, _: &Shot| true;
                    if !self.shown(job, window, &picture, limit, written, sure, Some(&before))?
                        || self.hidden(window, ours)?
                    {
                        if !self.live(job.epoch) {
                            return Ok(Sent::Stopped);
                        }
                        return Ok(Sent::Vain(Vain::Unchanged));
                    }
                    self.stirred = None;
                }
                // In a run of presses of controls already on screen, the first
                // shows the application is listening and the last is checked;
                // those between do not wait to be told what they changed, nor
                // does a "Clear" that may find nothing to clear.
                Act::Press { element }
                    if (job.done > 1 || clears(job, *element))
                        && matches!(job.step.acts.get(job.done), Some(Act::Press { element })
                        if job.seen.elements.iter().any(|e| e.id == *element && e.showing)) =>
                {
                    typed_as = None;
                    self.stirred = None;
                }
                // Where the caret went, or what was selected, shows in what is
                // typed there.
                Act::Keys { .. }
                    if matches!(job.step.acts.get(job.done), Some(Act::Type { .. })) =>
                {
                    typed_as = None;
                    self.stirred = None;
                }
                // In front already, so there is nothing to wait for.
                Act::Open { .. } if self.already(&act)? => {
                    typed_as = None;
                    self.stirred = None;
                }
                _ => {
                    typed_as = None;
                    if self.settle(job, &before, limit, false)?.is_none() {
                        if !self.live(job.epoch) {
                            return Ok(Sent::Stopped);
                        }
                        if self.already(&act)? {
                            self.stirred = None;
                        } else {
                            return Ok(Sent::Vain(match &act {
                                Act::Open { target } => Vain::Unopened(target.clone()),
                                _ => Vain::Unchanged,
                            }));
                        }
                    } else if front.is_none_or(|front| self.arrived(job, &front)) {
                        // The change is the proof that the act landed.
                        self.stirred = None;
                    }
                    if let Some(want) = &want {
                        if !self.shows(job, want, limit)? {
                            return Ok(Sent::Vain(Vain::Differs));
                        }
                    }
                }
            }
        }
        Ok(Sent::Yes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A white picture with these rows grey from `x` on.
    fn picture(rows: std::ops::Range<usize>, x: usize) -> Shot {
        let (w, h) = (100, 100);
        let grey = |at: usize| rows.contains(&(at / w)) && at % w >= x;
        let rgba = (0..w * h).flat_map(|at| [if grey(at) { 200 } else { 255 }; 4]);
        Shot {
            w: w as _,
            h: h as _,
            rgba: rgba.collect(),
        }
    }

    #[test]
    fn a_page_that_moves_is_told_from_the_glow_at_its_end() {
        let still = picture(0..0, 0);
        assert!(broad(&still, &picture(20..80, 0)));
        assert!(!broad(&still, &picture(85..95, 0)), "a glow");
        assert!(!broad(&still, &picture(0..100, 98)), "a scroll bar");
        assert!(!broad(&still, &still));
    }
}
