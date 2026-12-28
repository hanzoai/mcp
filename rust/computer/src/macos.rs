//! macOS: AXUIElement for windows and controls, CGEvent for input,
//! ScreenCaptureKit for pixels.
//!
//! Units are points, the space AXUIElement and CGEvent share across displays of
//! any scale; `shot` returns one pixel per point so the two agree.

mod ax;
#[path = "common.rs"]
mod common;
mod idle;
mod input;
mod rules;
mod screen;
mod walk;

use crate::{Act, Button, Element, Native, Rect, Role, Shot, Tree, Window};
use anyhow::{anyhow, bail, Result};
use ax::Ax;
use common::{Cache, Tabs, Target};
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
use objc2_application_services::{AXError, AXIsProcessTrusted};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    kCGWindowLayer, kCGWindowOwnerName, kCGWindowOwnerPID, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};
use objc2_foundation::{NSString, NSURL};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};
use walk::{Found, Frame, Walked};

/// Longest one message to an application may take.
const TIMEOUT: f32 = 0.5;
const FRESH: Duration = Duration::from_millis(250);
/// Longest wait for a browser to build its page tree.
const PAGE: Duration = Duration::from_millis(1500);
const HANDLES: usize = 20_000;

/// An application that owns an ordinary window.
struct Owner {
    pid: u32,
    name: String,
    bundle: String,
}

struct Known {
    window: Window,
    ax: Ax,
    bundle: String,
}

pub struct Mac {
    input: input::Input,
    watch: std::result::Result<idle::Watch, String>,
    windows: HashMap<u64, Known>,
    handles: HashMap<u64, (Ax, Element)>,
    tabs: Tabs,
    trees: Cache<u64, Tree>,
}

// SAFETY: the CF objects held here have atomic reference counts and the
// accessibility and event calls have no thread affinity; `&mut self` on every
// method keeps them on one thread at a time.
unsafe impl Send for Mac {}

fn entry(
    dictionary: &CFDictionary<CFString, CFType>,
    key: &CFString,
) -> Option<CFRetained<CFType>> {
    dictionary.get(key)
}

/// Owners of ordinary windows, front to back. Read from the window server each
/// time: NSWorkspace's list only updates on a running main loop.
fn owners() -> Vec<Owner> {
    let Some(list) = CGWindowListCopyWindowInfo(CGWindowListOption::ExcludeDesktopElements, 0)
    else {
        return Vec::new();
    };
    // SAFETY: the window list is an array of dictionaries keyed by strings.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    let mut out: Vec<Owner> = Vec::new();
    for info in list.iter() {
        // SAFETY: immutable constants CoreGraphics provides.
        let (layer, owner, name) =
            unsafe { (kCGWindowLayer, kCGWindowOwnerPID, kCGWindowOwnerName) };
        let number = |key| {
            entry(&info, key).and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64))
        };
        let (Some(0), Some(pid)) = (number(layer), number(owner)) else {
            continue;
        };
        let pid = pid as u32;
        if pid == std::process::id() || out.iter().any(|o| o.pid == pid) {
            continue;
        }
        let name = entry(&info, name)
            .and_then(|v| ax::text(&v))
            .unwrap_or_default();
        let application = running(pid);
        // Background services own windows too and may never answer.
        if application
            .as_ref()
            .is_some_and(|a| a.activationPolicy() == NSApplicationActivationPolicy::Prohibited)
        {
            continue;
        }
        let bundle = application
            .and_then(|a| a.bundleIdentifier())
            .map(|b| b.to_string())
            .unwrap_or_default();
        out.push(Owner { pid, name, bundle });
    }
    out
}

fn running(pid: u32) -> Option<objc2::rc::Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid as libc::pid_t)
}

fn electron(pid: u32) -> bool {
    running(pid)
        .and_then(|a| a.bundleURL())
        .and_then(|u| u.path())
        .is_some_and(|p| {
            Path::new(&p.to_string())
                .join("Contents/Frameworks/Electron Framework.framework")
                .exists()
        })
}

fn frontmost() -> Option<u32> {
    Ax::system()
        .element("AXFocusedApplication")
        .and_then(|a| a.pid())
        .or_else(|| {
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|a| a.processIdentifier() as u32)
        })
}

/// The bundle of an application called `name` in the usual folders.
fn installed(name: &str) -> Option<PathBuf> {
    let wanted = format!("{}.app", name.trim_end_matches(".app")).to_lowercase();
    let mut folders = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
        PathBuf::from("/System/Library/CoreServices"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        folders.push(PathBuf::from(home).join("Applications"));
    }
    folders
        .iter()
        .filter_map(|f| std::fs::read_dir(f).ok())
        .flatten()
        .flatten()
        .find_map(|e| (e.file_name().to_string_lossy().to_lowercase() == wanted).then(|| e.path()))
}

fn open(target: &str) -> Result<()> {
    let target = target.trim();
    let workspace = NSWorkspace::sharedWorkspace();
    let file = |path: &str| NSURL::fileURLWithPath(&NSString::from_str(path));
    let url = match common::target(target) {
        Target::Url => NSURL::URLWithString(&NSString::from_str(target)),
        Target::Path => Some(match (target.strip_prefix("~/"), std::env::var("HOME")) {
            (Some(rest), Ok(home)) => file(&format!("{home}/{rest}")),
            _ => file(target),
        }),
        Target::Bundle => {
            workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(target))
        }
        Target::Name => None,
    }
    // A name may hold dots, and then looks like a bundle identifier.
    .or_else(|| installed(target).map(|p| file(&p.to_string_lossy())))
    .ok_or_else(|| anyhow!("no application or URL called {target:?}"))?;
    if !workspace.openURL(&url) {
        bail!("macOS would not open {target:?}");
    }
    Ok(())
}

impl Mac {
    pub fn new() -> Result<Self> {
        // SAFETY: reads this process's trust state.
        if !unsafe { AXIsProcessTrusted() } {
            bail!("Accessibility permission is missing: System Settings > Privacy & Security > Accessibility");
        }
        Ax::system().timeout(TIMEOUT);
        let watch = idle::Watch::new().map_err(|e| e.to_string());
        Ok(Self {
            input: input::Input::new()?,
            watch,
            windows: HashMap::new(),
            handles: HashMap::new(),
            tabs: Tabs::default(),
            trees: Cache::new(FRESH),
        })
    }

    fn refresh(&mut self) -> Vec<Window> {
        let front = frontmost();
        let mut out = Vec::new();
        self.windows.clear();
        for owner in owners() {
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

    /// Walk a window, waking a browser's page tree if it has none, then keep
    /// what was found.
    fn read(&mut self, id: u64) -> Result<Walked> {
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
        let mut walked = walk::walk(&known.ax, &frame)?;
        if !walked.page && (rules::chromium(&known.bundle) || electron(frame.pid)) {
            walked = woken(&known.ax, &frame, walked)?;
        }
        if self.handles.len() + walked.found.len() > HANDLES {
            self.handles.clear();
        }
        for Found { element, ax } in &walked.found {
            self.handles
                .insert(element.id, (ax.clone(), element.clone()));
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

    fn focus(&mut self, window: u64) -> Result<()> {
        if !self.windows.contains_key(&window) {
            self.refresh();
        }
        let known = self
            .windows
            .get(&window)
            .ok_or_else(|| anyhow!("no such window"))?;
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
        if rect.w <= 0 || rect.h <= 0 || !held.showing {
            bail!("the element is not on the screen: Reach it first");
        }
        let window = held.window;
        self.focus(window)?;
        self.input.click(rect.center(), Button::Left, 1)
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
            let Ok(walked) = self.read(id) else { continue };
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
}

/// Ask a Chromium or Electron application for its page tree, walk again, and put
/// its settings back.
fn woken(window: &Ax, frame: &Frame, first: Walked) -> Result<Walked> {
    let app = Ax::app(frame.pid);
    // Chromium listens to the first, Electron to the second.
    let switched: Vec<&'static str> = ["AXEnhancedUserInterface", "AXManualAccessibility"]
        .into_iter()
        .filter(|name| app.boolean(name) != Some(true))
        .collect();
    if switched.is_empty() {
        return Ok(first);
    }
    // Some Electron releases report an error here and switch on all the same,
    // so the tree, not the status, says whether it worked.
    for name in &switched {
        app.set_boolean(name, true);
    }
    let deadline = Instant::now() + PAGE;
    let walked = loop {
        sleep(Duration::from_millis(100));
        match walk::walk(window, frame) {
            Ok(w) if !w.page && Instant::now() < deadline => continue,
            other => break other,
        }
    };
    for name in switched {
        app.set_boolean(name, false);
    }
    walked
}

impl Native for Mac {
    fn windows(&mut self) -> Result<Vec<Window>> {
        autoreleasepool(|_| Ok(self.refresh()))
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        autoreleasepool(|_| {
            let now = Instant::now();
            // A named window read a moment ago needs no look at the others.
            if let Some(tree) = window.and_then(|id| self.trees.get(&id, now)) {
                return Ok(tree);
            }
            let id = self.find(window)?;
            if let Some(tree) = self.trees.get(&id, now) {
                return Ok(tree);
            }
            let walked = self.read(id)?;
            let window = self
                .windows
                .get(&id)
                .ok_or_else(|| anyhow!("no such window"))?
                .window
                .clone();
            let tree = Tree {
                window,
                elements: walked.found.into_iter().map(|f| f.element).collect(),
            };
            self.trees.put(id, tree.clone(), now);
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
            Act::Drag { from, to } => self.input.drag(*from, *to),
            Act::Scroll { x, y, lines } => self.input.scroll((*x, *y), *lines),
            Act::Type { text } => self.input.text(text),
            Act::Keys { chord } => self.input.chord(chord),
            Act::Focus { window } => self.focus(*window),
            Act::Reach { element } => self.reach(*element),
            Act::Open { target } => open(target),
        })
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok(screen::size())
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        self.input.pointer()
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        autoreleasepool(|_| screen::shot(rect))
    }

    fn idle(&mut self) -> Result<Duration> {
        match &self.watch {
            Ok(watch) => watch.idle(),
            // The permission may have been granted since.
            Err(_) => {
                let watch = idle::Watch::new()?;
                let idle = watch.idle();
                self.watch = Ok(watch);
                idle
            }
        }
    }
}
