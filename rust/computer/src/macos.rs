//! macOS: AXUIElement for windows and controls, CGEvent for input,
//! ScreenCaptureKit for pixels, Vision for the words in them.
//!
//! Units are points, the space AXUIElement and CGEvent share across displays of
//! any scale; `shot` returns one pixel per point so the two agree.

mod app;
mod ax;
#[path = "common.rs"]
mod common;
mod input;
mod menu;
mod page;
mod rules;
mod screen;
mod stream;
pub(crate) mod text;
mod walk;
mod watch;
mod window;

use crate::page::Reload;
use crate::{Act, Button, Element, Native, Rect, Role, Screen, Shape, Shot, Status, Tree, Window, Word};
use anyhow::{anyhow, bail, Result};
use ax::Ax;
use common::{Cache, Changes, Tabs};
use objc2::rc::autoreleasepool;
use objc2_application_services::{AXError, AXIsProcessTrusted};
use objc2_core_foundation::{CFNumber, CFString};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use walk::{Found, Frame, Walked};
use watch::Watch;

/// Longest one message to an application may take.
const TIMEOUT: f32 = 0.5;
/// How long one step of a slider may take, and how many are worth taking.
const STEP: Duration = Duration::from_millis(100);
const STEPS: usize = 1000;
/// How long a field may take to show what it was given.
const TAKEN: Duration = Duration::from_millis(500);
/// How long a walk is reused: while the application reports its changes, and
/// while it does not.
const HEARD: Duration = Duration::from_secs(5);
const UNHEARD: Duration = Duration::from_millis(250);
/// Longest wait for a browser to build its page tree.
const PAGE: Duration = Duration::from_millis(1500);
const HANDLES: usize = 20_000;

struct Known {
    window: Window,
    /// The window server's number.
    number: u32,
}

pub struct Mac {
    // Dropped in this order: held keys come up first.
    input: input::Input,
    watch: Watch,
    changes: Arc<Changes>,
    /// How far `wait` has reported.
    seen: u64,
    /// The windows as the window server last listed them.
    windows: HashMap<u64, Known>,
    /// The accessibility element of each window that has been looked at or
    /// acted on.
    elements: HashMap<u64, Ax>,
    /// Applications that did not answer: not asked again until in front.
    silent: HashSet<u32>,
    front: Option<u32>,
    bundles: HashMap<u32, String>,
    /// Windows whose page has been waited for.
    waited: HashSet<u64>,
    handles: HashMap<u64, (Ax, Element)>,
    /// The elements that are menu commands.
    commands: HashSet<u64>,
    tabs: Tabs,
    /// Where the last walk of each window found its page and scroll state.
    marks: HashMap<u64, walk::Marks>,
    reload: Reload,
    trees: Cache<u64, Tree>,
    /// The terminals found in each window that has any to find.
    shells: Cache<u64, Vec<Element>>,
    capture: screen::Capture,
    woken: HashMap<u32, app::Woken>,
    /// Where each maximized window was before.
    placed: HashMap<u64, Rect>,
}

// SAFETY: the CF objects held here have atomic reference counts and the
// accessibility and event calls have no thread affinity; `&mut self` on every
// method keeps them on one thread at a time.
unsafe impl Send for Mac {}

impl Mac {
    pub fn new() -> Result<Self> {
        // SAFETY: reads this process's trust state.
        if !unsafe { AXIsProcessTrusted() } {
            bail!("Accessibility permission is missing: System Settings > Privacy & Security > Accessibility");
        }
        Ax::system().timeout(TIMEOUT);
        let changes = Arc::new(Changes::default());
        Ok(Self {
            input: input::Input::new()?,
            watch: Watch::new(changes.clone())?,
            changes,
            seen: 0,
            windows: HashMap::new(),
            elements: HashMap::new(),
            silent: HashSet::new(),
            front: None,
            bundles: HashMap::new(),
            waited: HashSet::new(),
            handles: HashMap::new(),
            commands: HashSet::new(),
            tabs: Tabs::default(),
            marks: HashMap::new(),
            reload: Reload::default(),
            trees: Cache::new(),
            shells: Cache::new(),
            capture: screen::Capture::default(),
            woken: HashMap::new(),
            placed: HashMap::new(),
        })
    }

    /// The windows, from the window server alone.
    fn refresh(&mut self) -> Vec<Window> {
        let listed = app::listed();
        let front = listed.iter().find(|w| w.onscreen).map(|w| w.pid);
        if front != self.front {
            self.front = front;
            if let Some(pid) = front {
                self.silent.remove(&pid);
                self.watch.front(pid);
            }
        }
        self.windows.clear();
        // While a window of ours has the keyboard, no listed one does.
        let mut focused = front.filter(|_| !app::ours());
        let mut out = Vec::with_capacity(listed.len());
        for w in listed {
            // The front application's first window on screen has the keyboard.
            let has = w.onscreen && focused == Some(w.pid);
            if has {
                focused = None;
            }
            let window = Window {
                id: common::id(w.pid, w.number.into()),
                pid: w.pid,
                app: w.owner,
                title: w.title,
                rect: w.rect,
                focused: has,
            };
            out.push(window.clone());
            let number = w.number;
            self.windows.insert(window.id, Known { window, number });
        }
        self.elements.retain(|id, _| self.windows.contains_key(id));
        self.marks.retain(|id, _| self.windows.contains_key(id));
        out
    }

    /// Bring one listed window up to date without listing the others.
    fn update(&mut self, id: u64) -> bool {
        let Some(known) = self.windows.get_mut(&id) else {
            return false;
        };
        let Some(now) = app::one(known.number) else {
            return false;
        };
        known.window.rect = now.rect;
        known.window.title = now.title;
        true
    }

    fn find(&mut self, window: Option<u64>) -> Result<u64> {
        let windows = self.refresh();
        match window {
            Some(id) => windows.iter().find(|w| w.id == id),
            None => windows
                .iter()
                .find(|w| w.focused)
                .or_else(|| windows.first()),
        }
        .map(|w| w.id)
        .ok_or_else(|| anyhow!("no such window"))
    }

    fn bundle(&mut self, pid: u32) -> &str {
        self.bundles.entry(pid).or_insert_with(|| app::bundle(pid))
    }

    /// The accessibility element of one window, asking only its application.
    fn element(&mut self, window: u64) -> Result<Ax> {
        if let Some(ax) = self.elements.get(&window) {
            if ax.alive() {
                return Ok(ax.clone());
            }
        }
        let known = self.known(window)?;
        let (pid, number) = (known.window.pid, known.number);
        if self.silent.contains(&pid) && self.front != Some(pid) {
            bail!("the application did not answer; it is asked again when it comes to the front");
        }
        let listed = match Ax::app(pid).elements("AXWindows") {
            Ok(windows) => windows,
            Err(error) => {
                if error == AXError::CannotComplete {
                    self.silent.insert(pid);
                }
                bail!("could not reach the window: {}", ax::describe(error));
            }
        };
        let numbers: Vec<Option<u32>> = listed.iter().map(Ax::window_number).collect();
        let found = numbers.iter().position(|n| *n == Some(number));
        let ax = found.map(|at| listed[at].clone()).ok_or_else(|| {
            anyhow!("accessibility does not list window {number}, only {numbers:?}: it may be on another space or a background tab")
        })?;
        self.elements.insert(window, ax.clone());
        Ok(ax)
    }

    /// Walk a window, waking a browser's page tree if it has none, then keep
    /// what was found.
    fn read_window(&mut self, id: u64) -> Result<Walked> {
        let root = self.element(id)?;
        let window = self.known(id)?.window.clone();
        let bundle = self.bundle(window.pid);
        let (terminal, chromium) = (rules::terminal(bundle), rules::chromium(bundle));
        let bundle_is_safari = bundle.starts_with("com.apple.Safari");
        let frame = Frame {
            id,
            pid: window.pid,
            rect: window.rect,
            terminal,
            browser: chromium || bundle_is_safari,
        };
        let mut walked = walk::walk(&root, &frame)?;
        // Once for each window: one with no page is not waited on again.
        if !walked.page && !self.waited.contains(&id) {
            let mut woken = false;
            if !self.woken.contains_key(&window.pid) && (chromium || app::electron(window.pid)) {
                if let Some(switched) = app::Woken::new(window.pid) {
                    self.woken.insert(window.pid, switched);
                    woken = true;
                }
            }
            // A WebKit page fills in once something has asked for it.
            if woken || walked.empty {
                self.waited.insert(id);
                walked = self.page(&root, &frame)?;
            }
        }
        self.marks.insert(id, walked.marks.clone());
        // Asked for after the walk, so the two do not queue behind each other.
        self.watch.observe(window.pid);
        self.keep(&walked.found);
        let visible: Vec<u64> = walked
            .found
            .iter()
            .filter(|f| f.element.role == Role::Terminal)
            .map(|f| f.element.id)
            .collect();
        self.tabs.learn(&walked.tabs, &visible);
        Ok(walked)
    }

    /// The last walk of a window, while nothing has happened to make it wrong.
    fn cached(&self, window: u64) -> Option<Tree> {
        let (stamp, tree) = self.trees.get(&window, Instant::now())?;
        self.changes.quiet(tree.window.pid, stamp).then_some(tree)
    }

    /// Walk again each time the application reports a change, until the page is
    /// there or the time is up.
    fn page(&self, root: &Ax, frame: &Frame) -> Result<Walked> {
        let deadline = Instant::now() + PAGE;
        loop {
            let stamp = self.changes.stamp();
            let walked = walk::walk(root, frame)?;
            let left = deadline.saturating_duration_since(Instant::now());
            if walked.page || left.is_zero() {
                return Ok(walked);
            }
            self.changes.wait(stamp, left);
        }
    }

    fn keep(&mut self, found: &[Found]) {
        if self.handles.len() + found.len() > HANDLES {
            self.handles.clear();
            self.commands.clear();
        }
        for Found { element, ax } in found {
            self.handles
                .insert(element.id, (ax.clone(), element.clone()));
        }
    }

    fn handle(&self, element: u64) -> Result<&(Ax, Element)> {
        let held = self
            .handles
            .get(&element)
            .ok_or_else(|| anyhow!("no such element: look again"))?;
        if !held.0.alive() {
            bail!("the element is gone: look again");
        }
        Ok(held)
    }

    /// The window as last listed, listing again if it is not there.
    fn known(&mut self, window: u64) -> Result<&Known> {
        if !self.windows.contains_key(&window) {
            self.refresh();
        }
        self.windows
            .get(&window)
            .ok_or_else(|| anyhow!("no such window"))
    }

    fn focus(&mut self, window: u64) -> Result<()> {
        let ax = self.element(window)?;
        let app = Ax::app(self.known(window)?.window.pid);
        // Restoring a minimized window and marking it main are refused by some
        // applications that still raise; the raise decides.
        if ax.boolean("AXMinimized") == Some(true) {
            ax.set_boolean("AXMinimized", false);
        }
        let front = app.set_boolean("AXFrontmost", true);
        ax.set_boolean("AXMain", true);
        let raised = ax.perform("AXRaise");
        for error in [front, raised] {
            if error != AXError::Success {
                bail!("could not focus the window: {}", ax::describe(error));
            }
        }
        Ok(())
    }

    fn press(&mut self, element: u64) -> Result<()> {
        let (ax, held) = self.handle(element)?;
        let (ax, window, showing) = (ax.clone(), held.window, held.showing);
        // A menu command acts on the application's main window.
        if self.commands.contains(&element) {
            self.focus(window)?;
        }
        if ax.actions().iter().any(|a| a == "AXPress") {
            return match ax.perform("AXPress") {
                AXError::Success => Ok(()),
                // A press that opens a modal dialog or menu is answered late.
                AXError::CannotComplete => Err(anyhow!(
                    "press: the application did not answer in time; it may have acted"
                )),
                error => Err(anyhow!("press: {}", ax::describe(error))),
            };
        }
        // No action of its own: click where it is now.
        let rect = walk::rect(
            ax.attr("AXPosition").ok().as_ref(),
            ax.attr("AXSize").ok().as_ref(),
        );
        if rect.w <= 0 || rect.h <= 0 || !showing {
            bail!("the element is not on the screen: Reach it first");
        }
        self.focus(window)?;
        self.input.click(rect.center(), Button::Left, 1)
    }

    fn set(&mut self, element: u64, value: &str) -> Result<()> {
        let (ax, held) = self.handle(element)?;
        if held.secret {
            bail!("a password field is never filled");
        }
        let error = match held.role {
            Role::Slider => {
                let number: f64 = value
                    .trim()
                    .parse()
                    .map_err(|_| anyhow!("a slider takes a number, not {value:?}"))?;
                let error = ax.set("AXValue", &CFNumber::new_f64(number));
                // A page's slider may say yes and stay where it is.
                if error == AXError::Success && slide(ax, number) {
                    return Ok(());
                }
                if error == AXError::Success {
                    bail!("the slider did not move to {number}");
                }
                error
            }
            Role::Field => {
                let before = ax.string("AXValue");
                let text = CFString::from_str(value);
                let error = ax.set("AXValue", &text);
                // A page takes it in its own time, and some only once the
                // field has the focus.
                let taken = || {
                    before.as_deref() == Some(value) || {
                        let started = Instant::now();
                        while ax.string("AXValue") == before && started.elapsed() < TAKEN {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        ax.string("AXValue") != before
                    }
                };
                if error == AXError::Success && !taken() {
                    ax.set_boolean("AXFocused", true);
                    ax.set("AXValue", &text);
                    if !taken() {
                        bail!("the field did not take the text: Reach it and Type instead");
                    }
                }
                error
            }
            _ => bail!("only a field or a slider takes a value"),
        };
        if error != AXError::Success {
            bail!("could not set the value: {}", ax::describe(error));
        }
        Ok(())
    }

    fn reach(&mut self, element: u64) -> Result<()> {
        // A terminal in a background tab comes forward through its tab.
        if let Some((tab, _)) = self.tabs.tab_of(element).and_then(|t| self.handles.get(&t)) {
            if tab.string("AXValue").as_deref() != Some("1") {
                let error = tab.perform("AXPress");
                if error != AXError::Success {
                    bail!("could not select the tab: {}", ax::describe(error));
                }
            }
        }
        let (ax, held) = self.handle(element)?;
        let (ax, window, tab) = (ax.clone(), held.window, held.role == Role::Tab);
        self.focus(window)?;
        let error = if tab {
            ax.perform("AXPress")
        } else {
            ax.set_boolean("AXFocused", true)
        };
        if error != AXError::Success {
            bail!("could not reach the element: {}", ax::describe(error));
        }
        Ok(())
    }

    /// The terminals of one window, kept while its application reports nothing.
    fn shells_of(&mut self, id: u64) -> Vec<Element> {
        let Some(pid) = self.windows.get(&id).map(|k| k.window.pid) else {
            return Vec::new();
        };
        if let Some((stamp, held)) = self.shells.get(&id, Instant::now()) {
            if self.changes.quiet(pid, stamp) {
                return held;
            }
        }
        let stamp = self.changes.stamp();
        // One stuck window must not hide the others.
        let Ok(walked) = self.read_window(id) else {
            return Vec::new();
        };
        let mut out: Vec<Element> = walked
            .found
            .iter()
            .filter(|f| f.element.role == Role::Terminal)
            .map(|f| f.element.clone())
            .collect();
        for (tab, _) in walked.tabs.iter().filter(|(_, selected)| !selected) {
            let held: Vec<Element> = self
                .tabs
                .terminals(*tab)
                .iter()
                .filter_map(|t| self.handles.get(t))
                .filter(|(ax, _)| ax.alive())
                .map(|(_, e)| Element {
                    showing: false,
                    focused: false,
                    ..e.clone()
                })
                .collect();
            if !held.is_empty() {
                out.extend(held);
            } else if let Some((_, button)) = self.handles.get(tab) {
                // Never shown: stand in with the tab, which Reach selects.
                out.push(Element {
                    role: Role::Terminal,
                    value: None,
                    focused: false,
                    showing: false,
                    ..button.clone()
                });
            }
        }
        let ttl = if self.watch.observes(pid) {
            HEARD
        } else {
            UNHEARD
        };
        self.shells.put(id, out.clone(), stamp, Instant::now(), ttl);
        out
    }

    fn terminals_now(&mut self) -> Vec<Element> {
        self.refresh();
        let all: Vec<(u64, u32)> = self
            .windows
            .values()
            .map(|k| (k.window.id, k.window.pid))
            .collect();
        let ids: Vec<u64> = all
            .into_iter()
            .filter(|&(_, pid)| rules::terminal(self.bundle(pid)))
            .map(|(id, _)| id)
            .collect();
        let mut out: Vec<Element> = Vec::new();
        for id in ids {
            out.extend(self.shells_of(id));
        }
        out.sort_by_key(|e| (e.pid, e.window, e.rect.y, e.rect.x, e.id));
        out.dedup_by_key(|e| e.id);
        out
    }

    /// Returns once the window server shows the window as asked.
    fn shape(&mut self, window: u64, shape: Shape) -> Result<()> {
        let ax = self.element(window)?;
        let number = self.known(window)?.number;
        let full = || ax.boolean("AXFullScreen") == Some(true);
        let minimized = || ax.boolean("AXMinimized") == Some(true);
        let restored = || window::settled(number, |shown, _| shown && !minimized() && !full());
        match shape {
            Shape::Minimized => {
                window::flag(&ax, "AXMinimized", true)?;
                window::settled(number, |shown, _| !shown)
            }
            Shape::Full => {
                window::flag(&ax, "AXFullScreen", true)?;
                window::settled(number, |shown, _| shown && full())
            }
            Shape::Maximized => {
                let known = self.known(window)?;
                let (pid, before) = (known.window.pid, known.window.rect);
                if full() {
                    bail!("the window is full screen: make it Normal first");
                }
                if minimized() {
                    window::flag(&ax, "AXMinimized", false)?;
                    restored()?;
                }
                window::maximize(&ax, pid, before)?;
                self.placed.entry(window).or_insert(before);
                window::caught_up(&ax, number)
            }
            Shape::Normal => {
                if full() {
                    window::flag(&ax, "AXFullScreen", false)?;
                    return restored();
                }
                if minimized() {
                    window::flag(&ax, "AXMinimized", false)?;
                    return restored();
                }
                match self.placed.remove(&window) {
                    Some(rect) => {
                        window::place(&ax, rect)?;
                        window::caught_up(&ax, number)
                    }
                    None => Ok(()),
                }
            }
        }
    }
}

/// Where a slider stands, once it has stopped being where it was.
fn level(ax: &Ax, was: Option<f64>) -> Option<f64> {
    let read = || {
        let value = ax.attr("AXValue").ok()?;
        value.downcast_ref::<CFNumber>().and_then(CFNumber::as_f64)
    };
    let started = Instant::now();
    loop {
        let now = read();
        if now != was || started.elapsed() > STEP {
            return now;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Step a slider to `number`, or to the step that reaches past it. Whether it
/// got there.
fn slide(ax: &Ax, number: f64) -> bool {
    let close = |at: f64| (at - number).abs() < 1e-6;
    let mut at = level(ax, None);
    // One that took the value shows it within a step's time.
    if at.is_some_and(|at| !close(at)) {
        at = level(ax, at);
    }
    for _ in 0..STEPS {
        let Some(now) = at else { return false };
        if close(now) {
            return true;
        }
        let up = now < number;
        let action = if up { "AXIncrement" } else { "AXDecrement" };
        if ax.perform(action) != AXError::Success {
            return false;
        }
        at = level(ax, Some(now));
        match at {
            Some(next) if next == now => return false,
            Some(next) if (next < number) != up => return true,
            _ => {}
        }
    }
    false
}

impl Native for Mac {
    fn windows(&mut self) -> Result<Vec<Window>> {
        autoreleasepool(|_| Ok(self.refresh()))
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        autoreleasepool(|_| {
            let id = match window {
                // A named window read a moment ago needs no look at the others.
                Some(id) if self.cached(id).is_some() || self.update(id) => id,
                _ => self.find(window)?,
            };
            if let Some(tree) = self.cached(id) {
                return Ok(tree);
            }
            let stamp = self.changes.stamp();
            let walked = self.read_window(id)?;
            let mut window = self.known(id)?.window.clone();
            if window.title.is_empty() {
                window.title = self.element(id)?.string("AXTitle").unwrap_or_default();
            }
            let ttl = if self.watch.observes(window.pid) {
                HEARD
            } else {
                UNHEARD
            };
            let tree = Tree {
                window,
                elements: walked.found.into_iter().map(|f| f.element).collect(),
            };
            self.trees.put(id, tree.clone(), stamp, Instant::now(), ttl);
            Ok(tree)
        })
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        autoreleasepool(|_| Ok(self.terminals_now()))
    }

    fn text(&mut self, element: u64, tail: usize) -> Result<String> {
        autoreleasepool(|_| {
            let (ax, held) = self.handle(element)?;
            if held.secret || ax.string("AXSubrole").is_some_and(|s| rules::secret(&s)) {
                bail!("a password field is never read");
            }
            if held.role == Role::Tab {
                bail!("this tab has not been shown yet: Reach it first");
            }
            let text = ax
                .end_of_text(tail)
                .or_else(|| ax.string("AXValue"))
                .unwrap_or_else(|| held.name.clone());
            Ok(common::tail(&text, tail))
        })
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        self.trees.clear();
        self.shells.clear();
        self.capture.acted = Some(Instant::now());
        autoreleasepool(|_| match act {
            Act::Press { element } => self.press(*element),
            Act::Click {
                x,
                y,
                button,
                count,
            } => self.input.click((*x, *y), *button, *count),
            Act::Move { x, y } => self.input.moved((*x, *y)),
            Act::Drag { from, to, button } => self.input.drag(*from, *to, *button),
            Act::Scroll {
                x,
                y,
                lines,
                across,
            } => self.input.scroll((*x, *y), *lines, *across),
            Act::Type { text } => self.input.text(text),
            Act::Keys { chord } => self.input.chord(chord),
            Act::Hold { chord } => self.input.hold(chord),
            Act::Release { chord } => self.input.release(chord),
            Act::Set { element, value } => self.set(*element, value),
            Act::Focus { window } => self.focus(*window),
            Act::Shape { window, shape } => self.shape(*window, *shape),
            Act::Place { window, rect } => {
                let ax = self.element(*window)?;
                window::place(&ax, *rect)?;
                window::caught_up(&ax, self.known(*window)?.number)
            }
            Act::Close { window } => window::close(&self.element(*window)?),
            Act::Reach { element } => self.reach(*element),
            Act::Open { target } => app::open(target),
        })
    }

    fn menu(&mut self, window: Option<u64>) -> Result<Vec<Element>> {
        autoreleasepool(|_| {
            let id = self.find(window)?;
            let pid = self.known(id)?.window.pid;
            let found = menu::commands(pid, id)?;
            self.keep(&found);
            self.commands.extend(found.iter().map(|f| f.element.id));
            Ok(found.into_iter().map(|f| f.element).collect())
        })
    }

    fn status(&mut self, window: u64) -> Result<Status> {
        autoreleasepool(|_| {
            if !self.marks.contains_key(&window) {
                self.read_window(window)?;
            }
            Ok(self.marks.get(&window).map_or_else(Status::default, |marks| {
                page::status(marks, &mut self.reload, window)
            }))
        })
    }

    fn help(&mut self, element: u64) -> Result<String> {
        autoreleasepool(|_| {
            let (ax, held) = self.handle(element)?;
            Ok(page::help(ax, &held.name))
        })
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        autoreleasepool(|_| self.capture.shot(rect))
    }

    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        autoreleasepool(|_| text::read(&mut self.capture, rect))
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok(screen::size())
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        autoreleasepool(|_| screen::displays())
    }

    fn over(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        autoreleasepool(|_| Ok(window::over(x, y)))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        self.input.pointer()
    }

    fn idle(&mut self) -> Result<Duration> {
        // The permission may have been granted since the watch began.
        if !self.watch.tapped() {
            self.watch = Watch::new(self.changes.clone())?;
        }
        self.watch.idle()
    }

    fn damage(&mut self, within: Duration) -> Result<Vec<Rect>> {
        autoreleasepool(|_| self.capture.damage(within))
    }

    fn wait(&mut self, within: Duration) -> Result<bool> {
        // Besides what has been looked at, listen to what is in front now.
        autoreleasepool(|_| self.refresh());
        self.watch.prune();
        if let Some(pid) = self.front {
            self.watch.observe(pid);
        }
        if !self.watch.tapped() && self.watch.deaf() {
            bail!("nothing on this desktop reports its changes: grant Accessibility and Input Monitoring");
        }
        let happened = self.changes.wait(self.seen, within);
        self.seen = self.changes.stamp();
        Ok(happened)
    }
}
