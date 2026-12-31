//! Windows: UI Automation for controls, `SendInput` for input, BitBlt for
//! pixels, Windows.Media.Ocr for the words in them. Units are physical pixels;
//! the process is made per-monitor DPI aware.

#[path = "common.rs"]
mod common;
mod damage;
mod events;
mod input;
mod menu;
mod ocr;
mod page;
mod rules;
mod screen;
mod system;
mod tree;
mod watch;
mod window;

use crate::page::Reload;
use crate::{Act, Button, Element, Native, Rect, Role, Screen, Shot, Status, Tree, Window, Word};
use ::windows::core::{Interface, BSTR};
use ::windows::Win32::UI::Accessibility::{
    ExpandCollapseState_Collapsed, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationRangeValuePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTextPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    UIA_ExpandCollapsePatternId, UIA_InvokePatternId, UIA_IsPasswordPropertyId,
    UIA_RangeValuePatternId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId,
    UIA_TextPatternId, UIA_TogglePatternId, UIA_ValuePatternId, UIA_ValueValuePropertyId,
    UIA_PATTERN_ID,
};
use ::windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use ::windows::Win32::UI::WindowsAndMessaging::IsHungAppWindow;
use anyhow::{anyhow, bail, Result};
use common::{Cache, Changes, Tabs};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tree::{Found, Reader, Walked};

/// How long a walk is reused: while the window reports its changes, and while
/// it does not.
const HEARD: Duration = Duration::from_secs(5);
const UNHEARD: Duration = Duration::from_millis(250);
/// Longest wait for a browser to build its page tree.
const PAGE: Duration = Duration::from_millis(1500);
const HANDLES: usize = 20_000;

pub struct Windows {
    // Dropped in this order: held keys come up first, and every interface is
    // released before the apartment.
    held: input::Held,
    events: events::Events,
    reader: Reader,
    watch: std::result::Result<watch::Watch, String>,
    changes: Arc<Changes>,
    /// How far `wait` has reported.
    seen: u64,
    handles: HashMap<u64, (IUIAutomationElement, Element)>,
    /// Menu commands by element id, as (window, command number).
    commands: HashMap<u64, (u64, u32)>,
    tabs: Tabs,
    /// Desktop duplication, opened at the first wait for damage.
    duplication: Option<damage::Damage>,
    trees: Cache<u64, Tree>,
    /// Where the last walk of each window found its page and scroll state.
    marks: HashMap<u64, tree::Marks>,
    reload: Reload,
    /// Windows whose page has been waited for.
    waited: HashSet<u64>,
    _apartment: system::Apartment,
}

// SAFETY: every interface held is used from the multithreaded apartment, where
// UI Automation objects are free threaded.
unsafe impl Send for Windows {}

fn pattern<T: Interface>(element: &IUIAutomationElement, id: UIA_PATTERN_ID) -> Option<T> {
    // SAFETY: a live element; an unsupported pattern is an error.
    unsafe { element.GetCurrentPatternAs(id) }.ok()
}

fn selected(element: &IUIAutomationElement) -> bool {
    // SAFETY: a live element.
    let value = unsafe { element.GetCurrentPropertyValue(UIA_SelectionItemIsSelectedPropertyId) };
    value.ok().and_then(|v| bool::try_from(&v).ok()) == Some(true)
}

fn select(tab: &IUIAutomationElement) -> Result<()> {
    let item: IUIAutomationSelectionItemPattern = pattern(tab, UIA_SelectionItemPatternId)
        .ok_or_else(|| anyhow!("the tab cannot be selected"))?;
    // SAFETY: a live pattern.
    unsafe { item.Select() }?;
    Ok(())
}

impl Windows {
    pub fn new() -> Result<Self> {
        // Fails when the host has already chosen an awareness, which stands.
        // SAFETY: a documented constant.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let apartment = system::Apartment::new()?;
        let reader = Reader::new()?;
        let changes = Arc::new(Changes::default());
        Ok(Self {
            held: input::Held::default(),
            events: events::Events::new(reader.automation.clone(), changes.clone())?,
            reader,
            watch: watch::Watch::new(changes.clone()).map_err(|e| e.to_string()),
            changes,
            seen: 0,
            handles: HashMap::new(),
            commands: HashMap::new(),
            tabs: Tabs::default(),
            duplication: None,
            trees: Cache::new(),
            marks: HashMap::new(),
            reload: Reload::default(),
            waited: HashSet::new(),
            _apartment: apartment,
        })
    }

    fn listed(&mut self) -> Result<Vec<Window>> {
        let windows = system::windows()?;
        let open: Vec<u64> = windows.iter().map(|w| w.id).collect();
        self.events.keep(&open);
        self.marks.retain(|id, _| open.contains(id));
        if let Some(front) = windows.iter().find(|w| w.focused) {
            self.events.front(front.id);
        }
        Ok(windows)
    }

    /// The named window, or the focused one, or the frontmost.
    fn find(&mut self, window: Option<u64>) -> Result<Window> {
        let all = self.listed()?;
        match window {
            Some(id) => all.into_iter().find(|w| w.id == id),
            None => {
                let at = all.iter().position(|w| w.focused).unwrap_or(0);
                all.into_iter().nth(at)
            }
        }
        .ok_or_else(|| anyhow!("no such window"))
    }

    /// Walk a window, waiting for a page that is still being built, then keep
    /// what was found.
    fn read_window(&mut self, window: &Window) -> Result<Walked> {
        let handle = system::hwnd(window.id);
        // SAFETY: any handle is accepted.
        if unsafe { IsHungAppWindow(handle) }.as_bool() {
            bail!("{} is not responding", window.app);
        }
        // Chromium and Electron build a page's tree once a client has asked.
        let chromium = system::class(handle) == "Chrome_WidgetWin_1";
        let deadline = Instant::now() + PAGE;
        let walked = loop {
            let stamp = self.changes.stamp();
            let (root, walked) = self.reader.walk(window.id, window.pid)?;
            self.events.listen(window.id, window.pid, &root);
            let left = deadline.saturating_duration_since(Instant::now());
            // Once for each window: one with no page is not waited on again.
            if walked.page
                || !(walked.empty || chromium)
                || self.waited.contains(&window.id)
                || left.is_zero()
            {
                break walked;
            }
            // A window with no page at all is not waited on twice.
            if !self.changes.wait(stamp, left) {
                break walked;
            }
        };
        self.waited.insert(window.id);
        self.marks.insert(window.id, walked.marks.clone());
        if self.handles.len() + walked.found.len() > HANDLES {
            self.handles.clear();
        }
        for Found { element, uia } in &walked.found {
            self.handles
                .insert(element.id, (uia.clone(), element.clone()));
        }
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

    fn alive(uia: &IUIAutomationElement) -> bool {
        // SAFETY: a dead element answers with an error.
        unsafe { uia.CurrentProcessId() }.is_ok()
    }

    fn handle(&self, element: u64) -> Result<&(IUIAutomationElement, Element)> {
        let held = self
            .handles
            .get(&element)
            .ok_or_else(|| anyhow!("no such element: look again"))?;
        if !Self::alive(&held.0) {
            bail!("the element is gone: look again");
        }
        Ok(held)
    }

    fn set(&mut self, element: u64, value: &str) -> Result<()> {
        let (uia, held) = self.handle(element)?;
        if held.secret {
            bail!("a password field is never filled");
        }
        if system::elevated(held.pid) {
            bail!(system::ELEVATED);
        }
        match held.role {
            Role::Slider => {
                let number: f64 = value
                    .trim()
                    .parse()
                    .map_err(|_| anyhow!("a slider takes a number, not {value:?}"))?;
                let range: IUIAutomationRangeValuePattern =
                    pattern(uia, UIA_RangeValuePatternId)
                        .ok_or_else(|| anyhow!("this slider takes no number"))?;
                // SAFETY: a live pattern.
                unsafe { range.SetValue(number) }?;
            }
            Role::Field => {
                let field: IUIAutomationValuePattern = pattern(uia, UIA_ValuePatternId)
                    .ok_or_else(|| {
                        anyhow!("the field's text cannot be replaced: Reach it and Type instead")
                    })?;
                // SAFETY: a live pattern.
                unsafe {
                    if field.CurrentIsReadOnly()?.as_bool() {
                        bail!("the field is read only");
                    }
                    field.SetValue(&BSTR::from(value))?;
                }
            }
            _ => bail!("only a field or a slider takes a value"),
        }
        Ok(())
    }

    fn press(&mut self, element: u64) -> Result<()> {
        if let Some(&(window, number)) = self.commands.get(&element) {
            return menu::run(window, number);
        }
        let (uia, held) = self.handle(element)?;
        if system::elevated(held.pid) {
            bail!(system::ELEVATED);
        }
        // SAFETY: each pattern is a live interface of this element.
        unsafe {
            if let Some(p) = pattern::<IUIAutomationInvokePattern>(uia, UIA_InvokePatternId) {
                p.Invoke()?;
            } else if let Some(p) = pattern::<IUIAutomationTogglePattern>(uia, UIA_TogglePatternId)
            {
                p.Toggle()?;
            } else if pattern::<IUIAutomationSelectionItemPattern>(uia, UIA_SelectionItemPatternId)
                .is_some()
            {
                select(uia)?;
            } else if let Some(p) =
                pattern::<IUIAutomationExpandCollapsePattern>(uia, UIA_ExpandCollapsePatternId)
            {
                if p.CurrentExpandCollapseState()? == ExpandCollapseState_Collapsed {
                    p.Expand()?;
                } else {
                    p.Collapse()?;
                }
            } else {
                // No action of its own: click where it is now.
                let r = uia.CurrentBoundingRectangle()?;
                let rect = Rect {
                    x: r.left,
                    y: r.top,
                    w: r.right - r.left,
                    h: r.bottom - r.top,
                };
                if rect.w <= 0 || rect.h <= 0 || !held.showing {
                    bail!("the element is not on the screen: Reach it first");
                }
                system::focus(system::hwnd(held.window))?;
                input::click(rect.center(), Button::Left, 1)?;
            }
        }
        Ok(())
    }

    fn reach(&mut self, element: u64) -> Result<()> {
        // A terminal in a background tab comes forward through its tab.
        if let Some((tab, _)) = self.tabs.tab_of(element).and_then(|t| self.handles.get(&t)) {
            if !selected(tab) {
                select(tab)?;
            }
        }
        let (uia, held) = self.handle(element)?;
        system::focus(system::hwnd(held.window))?;
        if held.role == Role::Tab {
            return select(uia);
        }
        // SAFETY: a live element.
        unsafe { uia.SetFocus() }?;
        Ok(())
    }

    fn terminals_now(&mut self) -> Result<Vec<Element>> {
        let mut out: Vec<Element> = Vec::new();
        for window in self.listed()? {
            let class = system::class(system::hwnd(window.id));
            if !matches!(
                class.as_str(),
                "CASCADIA_HOSTING_WINDOW_CLASS" | "ConsoleWindowClass"
            ) {
                continue;
            }
            // One stuck window must not hide the others.
            let Ok(walked) = self.read_window(&window) else {
                continue;
            };
            out.extend(
                walked
                    .found
                    .iter()
                    .filter(|f| f.element.role == Role::Terminal)
                    .map(|f| f.element.clone()),
            );
            for (tab, _) in walked.tabs.iter().filter(|(_, on)| !on) {
                let held: Vec<Element> = self
                    .tabs
                    .terminals(*tab)
                    .iter()
                    .filter_map(|t| self.handles.get(t))
                    .filter(|(uia, _)| Self::alive(uia))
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
        out.dedup_by_key(|e| e.id);
        Ok(out)
    }

    fn read_text(&self, element: u64, tail: usize) -> Result<String> {
        let (uia, held) = self.handle(element)?;
        // SAFETY: a live element.
        let password = unsafe { uia.GetCurrentPropertyValue(UIA_IsPasswordPropertyId) };
        if held.secret || password.ok().and_then(|v| bool::try_from(&v).ok()) != Some(false) {
            bail!("a password field is never read");
        }
        if held.role == Role::Tab {
            bail!("this tab has not been shown yet: Reach it first");
        }
        let text = match pattern::<IUIAutomationTextPattern>(uia, UIA_TextPatternId) {
            // SAFETY: live pattern and range; -1 asks for all of it.
            Some(p) => unsafe { p.DocumentRange()?.GetText(-1)? }.to_string(),
            None => tree::current_string(uia, UIA_ValueValuePropertyId)
                .unwrap_or_else(|| held.name.clone()),
        };
        // A console pads its buffer with blank rows.
        let text = if held.role == Role::Terminal {
            text.trim_end()
        } else {
            &text
        };
        Ok(common::tail(text, tail))
    }
}

/// A menu command as an element: it has no place on the screen.
fn command(window: &Window, command: &menu::Command) -> Element {
    let mut hasher = DefaultHasher::new();
    (window.id, command.number, &command.within, &command.name).hash(&mut hasher);
    Element {
        id: common::id(window.pid, hasher.finish()),
        role: Role::Item,
        name: command.name.clone(),
        value: None,
        rect: Rect::default(),
        window: window.id,
        pid: window.pid,
        enabled: command.enabled,
        focused: false,
        showing: false,
        secret: false,
        on: command.checked.then_some(true),
        within: command.within.clone(),
    }
}

impl Native for Windows {
    fn windows(&mut self) -> Result<Vec<Window>> {
        self.listed()
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        // A named window read a moment ago needs no look at the others.
        if let Some(tree) = window.and_then(|id| self.cached(id)) {
            return Ok(tree);
        }
        let window = self.find(window)?;
        if let Some(tree) = self.cached(window.id) {
            return Ok(tree);
        }
        let stamp = self.changes.stamp();
        let walked = self.read_window(&window)?;
        let id = window.id;
        let ttl = if self.events.listens(id) {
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
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        self.terminals_now()
    }

    fn text(&mut self, element: u64, tail: usize) -> Result<String> {
        self.read_text(element, tail)
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        self.trees.clear();
        match act {
            Act::Press { element } => self.press(*element),
            Act::Click {
                x,
                y,
                button,
                count,
            } => input::click((*x, *y), *button, *count),
            Act::Move { x, y } => input::moved((*x, *y)),
            Act::Drag { from, to, button } => input::drag(*from, *to, *button),
            Act::Scroll {
                x,
                y,
                lines,
                across,
            } => input::scroll((*x, *y), *lines, *across),
            Act::Type { text } => input::text(text),
            Act::Keys { chord } => self.held.chord(chord),
            Act::Hold { chord } => self.held.hold(chord),
            Act::Release { chord } => self.held.release(chord),
            Act::Set { element, value } => self.set(*element, value),
            Act::Focus { window } => system::focus(system::hwnd(*window)),
            Act::Shape { window, shape } => window::shape(*window, *shape),
            Act::Place { window, rect } => window::place(*window, *rect),
            Act::Close { window } => window::close(*window),
            Act::Reach { element } => self.reach(*element),
            Act::Open { target } => system::open(target),
        }
    }

    fn menu(&mut self, window: Option<u64>) -> Result<Vec<Element>> {
        let window = self.find(window)?;
        let mut out = Vec::new();
        for found in menu::commands(window.id)? {
            let element = command(&window, &found);
            self.commands.insert(element.id, (window.id, found.number));
            out.push(element);
        }
        Ok(out)
    }

    fn status(&mut self, window: u64) -> Result<Status> {
        if !self.marks.contains_key(&window) {
            self.look(Some(window))?;
        }
        Ok(self.marks.get(&window).map_or_else(Status::default, |marks| {
            page::status(marks, &mut self.reload, window)
        }))
    }

    fn help(&mut self, element: u64) -> Result<String> {
        if self.commands.contains_key(&element) {
            return Ok(String::new());
        }
        Ok(page::help(&self.handle(element)?.0))
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        screen::shot(rect)
    }

    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        ocr::read(rect)
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok(screen::size())
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        window::screens()
    }

    fn over(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        Ok(window::over(x, y))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        input::pointer()
    }

    fn idle(&mut self) -> Result<Duration> {
        match &self.watch {
            Ok(watch) => watch.idle(),
            Err(_) => {
                let watch = watch::Watch::new(self.changes.clone())?;
                let idle = watch.idle();
                self.watch = Ok(watch);
                idle
            }
        }
    }

    fn damage(&mut self, within: Duration) -> Result<Vec<Rect>> {
        if self.duplication.is_none() {
            self.duplication = damage::Damage::open().ok();
        }
        if let Some(duplication) = &mut self.duplication {
            match duplication.wait(within) {
                Ok(areas) => return Ok(areas),
                // Lost at a mode change or a secure desktop: opened again next time.
                Err(_) => self.duplication = None,
            }
        }
        // No duplication here, as in a remote session: the reader compares.
        if !self.wait(within)? {
            return Ok(Vec::new());
        }
        let (w, h) = screen::size();
        Ok(vec![Rect { x: 0, y: 0, w, h }])
    }

    fn wait(&mut self, within: Duration) -> Result<bool> {
        if let Err(missing) = &self.watch {
            bail!("nothing reports what changes: {missing}");
        }
        let happened = self.changes.wait(self.seen, within);
        self.seen = self.changes.stamp();
        Ok(happened)
    }
}
