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
mod rules;
mod screen;
mod text;
mod walk;
mod watch;
mod window;

use crate::{Act, Button, Element, Native, Rect, Role, Screen, Shape, Shot, Tree, Window, Word};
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
/// How long a walk is reused: while the application reports its changes, and
/// while it does not.
const HEARD: Duration = Duration::from_secs(5);
const UNHEARD: Duration = Duration::from_millis(250);
/// Longest wait for a browser to build its page tree.
const PAGE: Duration = Duration::from_millis(1500);
const HANDLES: usize = 20_000;

struct Known {
    window: Window,
    ax: Ax,
    bundle: String,
}

pub struct Mac {
    // Dropped in this order: held keys come up first.
    input: input::Input,
    watch: Watch,
    changes: Arc<Changes>,
    /// How far `wait` has reported.
    seen: u64,
    windows: HashMap<u64, Known>,
    handles: HashMap<u64, (Ax, Element)>,
    /// The elements that are menu commands.
    commands: HashSet<u64>,
    tabs: Tabs,
    trees: Cache<u64, Tree>,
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
            handles: HashMap::new(),
            commands: HashSet::new(),
            tabs: Tabs::default(),
            trees: Cache::new(),
            woken: HashMap::new(),
            placed: HashMap::new(),
        })
    }

    fn refresh(&mut self) -> Vec<Window> {
        let front = app::frontmost();
        let mut out = Vec::new();
        self.windows.clear();
        let owners = app::owners();
        let pids: Vec<u32> = owners.iter().map(|o| o.pid).collect();
        self.watch.observe(&pids);
        for owner in owners {
            let app = Ax::app(owner.pid);
            app.timeout(TIMEOUT);
            // An application that does not answer is left out, not waited for.
            let Ok(windows) = app.elements("AXWindows") else {
                continue;
            };
            let key = (front == Some(owner.pid))
                .then(|| app.element("AXFocusedWindow"))
                .flatten()
                .map(|w| w.identity());
            for ax in windows {
                let identity = ax.identity();
                let window = Window {
                    id: common::id(owner.pid, identity),
                    pid: owner.pid,
                    app: owner.name.clone(),
                    title: ax.string("AXTitle").unwrap_or_default(),
                    rect: walk::rect(
                        ax.attr("AXPosition").ok().as_ref(),
                        ax.attr("AXSize").ok().as_ref(),
                    ),
                    focused: key == Some(identity),
                };
                out.push(window.clone());
                self.windows.insert(
                    window.id,
                    Known {
                        window,
                        ax,
                        bundle: owner.bundle.clone(),
                    },
                );
            }
        }
        out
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

    /// Walk a window, waking a browser's page tree if it has none, then keep
    /// what was found.
    fn read_window(&mut self, id: u64) -> Result<Walked> {
        let known = self
            .windows
            .get(&id)
            .ok_or_else(|| anyhow!("no such window"))?;
        let frame = Frame {
            id,
            pid: known.window.pid,
            rect: known.window.rect,
            terminal: rules::terminal(&known.bundle),
        };
        let root = known.ax.clone();
        let chromium = rules::chromium(&known.bundle) || app::electron(frame.pid);
        let mut walked = walk::walk(&root, &frame)?;
        if !walked.page {
            let mut woken = false;
            if chromium && !self.woken.contains_key(&frame.pid) {
                if let Some(switched) = app::Woken::new(frame.pid) {
                    self.woken.insert(frame.pid, switched);
                    woken = true;
                }
            }
            // A WebKit page fills in once something has asked for it.
            if woken || walked.empty {
                walked = self.page(&root, &frame)?;
            }
        }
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
        let known = self.known(window)?;
        let app = Ax::app(known.window.pid);
        // Restoring a minimized window and marking it main are refused by some
        // applications that still raise; the raise decides.
        if known.ax.boolean("AXMinimized") == Some(true) {
            known.ax.set_boolean("AXMinimized", false);
        }
        let front = app.set_boolean("AXFrontmost", true);
        known.ax.set_boolean("AXMain", true);
        let raised = known.ax.perform("AXRaise");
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
                ax.set("AXValue", &CFNumber::new_f64(number))
            }
            Role::Field => {
                let before = ax.string("AXValue");
                let error = ax.set("AXValue", &CFString::from_str(value));
                let unchanged = before.as_deref() != Some(value) && ax.string("AXValue") == before;
                if error == AXError::Success && unchanged {
                    bail!("the field did not take the text: Reach it and Type instead");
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

    fn terminals_now(&mut self) -> Vec<Element> {
        self.refresh();
        let ids: Vec<u64> = self
            .windows
            .values()
            .filter(|k| rules::terminal(&k.bundle))
            .map(|k| k.window.id)
            .collect();
        let mut out: Vec<Element> = Vec::new();
        for id in ids {
            // One stuck window must not hide the others.
            let Ok(walked) = self.read_window(id) else {
                continue;
            };
            out.extend(
                walked
                    .found
                    .iter()
                    .filter(|f| f.element.role == Role::Terminal)
                    .map(|f| f.element.clone()),
            );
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
        }
        out.sort_by_key(|e| (e.pid, e.window, e.rect.y, e.rect.x, e.id));
        out.dedup_by_key(|e| e.id);
        out
    }

    fn shape(&mut self, window: u64, shape: Shape) -> Result<()> {
        let ax = self.known(window)?.ax.clone();
        match shape {
            Shape::Minimized => window::flag(&ax, "AXMinimized", true),
            Shape::Full => window::flag(&ax, "AXFullScreen", true),
            Shape::Maximized => {
                let known = self.known(window)?;
                let (pid, before) = (known.window.pid, known.window.rect);
                if ax.boolean("AXFullScreen") == Some(true) {
                    bail!("the window is full screen: make it Normal first");
                }
                if ax.boolean("AXMinimized") == Some(true) {
                    window::flag(&ax, "AXMinimized", false)?;
                }
                window::maximize(&ax, pid, before)?;
                self.placed.entry(window).or_insert(before);
                Ok(())
            }
            Shape::Normal => {
                if ax.boolean("AXFullScreen") == Some(true) {
                    return window::flag(&ax, "AXFullScreen", false);
                }
                if ax.boolean("AXMinimized") == Some(true) {
                    return window::flag(&ax, "AXMinimized", false);
                }
                match self.placed.remove(&window) {
                    Some(rect) => window::place(&ax, rect),
                    None => Ok(()),
                }
            }
        }
    }
}

impl Native for Mac {
    fn windows(&mut self) -> Result<Vec<Window>> {
        autoreleasepool(|_| Ok(self.refresh()))
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        autoreleasepool(|_| {
            let id = match window {
                // A named window read a moment ago needs no look at the others.
                Some(id) if self.cached(id).is_some() => id,
                _ => self.find(window)?,
            };
            if let Some(tree) = self.cached(id) {
                return Ok(tree);
            }
            let stamp = self.changes.stamp();
            let walked = self.read_window(id)?;
            let window = self
                .windows
                .get(&id)
                .ok_or_else(|| anyhow!("no such window"))?
                .window
                .clone();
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
            Act::Place { window, rect } => window::place(&self.known(*window)?.ax, *rect),
            Act::Close { window } => window::close(&self.known(*window)?.ax),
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

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        autoreleasepool(|_| screen::shot(rect))
    }

    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        autoreleasepool(|_| text::read(rect))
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

    fn wait(&mut self, within: Duration) -> Result<bool> {
        // Listen to whatever owns a window now.
        let windows = autoreleasepool(|_| self.refresh());
        if !self.watch.tapped() && !windows.iter().any(|w| self.watch.observes(w.pid)) {
            bail!("nothing on this desktop reports its changes: grant Accessibility and Input Monitoring");
        }
        let happened = self.changes.wait(self.seen, within);
        self.seen = self.changes.stamp();
        Ok(happened)
    }
}
