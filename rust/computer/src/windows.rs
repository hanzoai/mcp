//! Windows: UI Automation for controls, `SendInput` for input, BitBlt for
//! pixels. Units are physical pixels; the process is made per-monitor DPI aware.

#[path = "common.rs"]
mod common;
mod idle;
mod input;
mod rules;
mod screen;
mod system;
mod tree;

use crate::{Act, Button, Element, Native, Rect, Role, Shot, Tree, Window};
use ::windows::core::Interface;
use ::windows::Win32::UI::Accessibility::{
    ExpandCollapseState_Collapsed, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern, IUIAutomationTextPattern,
    IUIAutomationTogglePattern, UIA_ExpandCollapsePatternId, UIA_InvokePatternId,
    UIA_IsPasswordPropertyId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId,
    UIA_TextPatternId, UIA_TogglePatternId, UIA_ValueValuePropertyId, UIA_PATTERN_ID,
};
use ::windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use ::windows::Win32::UI::WindowsAndMessaging::IsHungAppWindow;
use anyhow::{anyhow, bail, Result};
use common::{Cache, Tabs};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tree::{Found, Reader, Walked};

const FRESH: Duration = Duration::from_millis(250);
const HANDLES: usize = 20_000;

pub struct Windows {
    reader: Reader,
    watch: std::result::Result<idle::Watch, String>,
    handles: HashMap<u64, (IUIAutomationElement, Element)>,
    tabs: Tabs,
    trees: Cache<u64, Tree>,
    /// Declared last: the interfaces above are released before the apartment.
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
        Ok(Self {
            reader: Reader::new()?,
            watch: idle::Watch::new().map_err(|e| e.to_string()),
            handles: HashMap::new(),
            tabs: Tabs::default(),
            trees: Cache::new(FRESH),
            _apartment: apartment,
        })
    }

    fn read(&mut self, window: &Window) -> Result<Walked> {
        // SAFETY: any handle is accepted.
        if unsafe { IsHungAppWindow(system::hwnd(window.id)) }.as_bool() {
            bail!("{} is not responding", window.app);
        }
        let walked = self.reader.walk(window.id, window.pid)?;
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

    fn press(&mut self, element: u64) -> Result<()> {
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
        for window in system::windows()? {
            let class = system::class(system::hwnd(window.id));
            if !matches!(
                class.as_str(),
                "CASCADIA_HOSTING_WINDOW_CLASS" | "ConsoleWindowClass"
            ) {
                continue;
            }
            // One stuck window must not hide the others.
            let Ok(walked) = self.read(&window) else {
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

impl Native for Windows {
    fn windows(&mut self) -> Result<Vec<Window>> {
        system::windows()
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        let now = Instant::now();
        // A named window read a moment ago needs no look at the others.
        if let Some(tree) = window.and_then(|id| self.trees.get(&id, now)) {
            return Ok(tree);
        }
        let all = system::windows()?;
        let window = match window {
            Some(id) => all.into_iter().find(|w| w.id == id),
            None => {
                let at = all.iter().position(|w| w.focused).unwrap_or(0);
                all.into_iter().nth(at)
            }
        }
        .ok_or_else(|| anyhow!("no such window"))?;
        if let Some(tree) = self.trees.get(&window.id, now) {
            return Ok(tree);
        }
        let walked = self.read(&window)?;
        let id = window.id;
        let tree = Tree {
            window,
            elements: walked.found.into_iter().map(|f| f.element).collect(),
        };
        self.trees.put(id, tree.clone(), now);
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
            Act::Drag { from, to } => input::drag(*from, *to),
            Act::Scroll { x, y, lines } => input::scroll((*x, *y), *lines),
            Act::Type { text } => input::text(text),
            Act::Keys { chord } => input::chord(chord),
            Act::Focus { window } => system::focus(system::hwnd(*window)),
            Act::Reach { element } => self.reach(*element),
            Act::Open { target } => system::open(target),
        }
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok(screen::size())
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        input::pointer()
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        screen::shot(rect)
    }

    fn idle(&mut self) -> Result<Duration> {
        match &self.watch {
            Ok(watch) => watch.idle(),
            Err(_) => {
                let watch = idle::Watch::new()?;
                let idle = watch.idle();
                self.watch = Ok(watch);
                idle
            }
        }
    }
}
