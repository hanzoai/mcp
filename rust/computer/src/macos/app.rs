//! Applications and their windows: what the window server lists, starting one,
//! and asking a browser for its page tree.

use super::ax::{self, Ax};
use super::common::{self, Target};
use crate::Rect;
use anyhow::{anyhow, bail, Result};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect,
};
use objc2_core_graphics::{
    kCGWindowAlpha, kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer, kCGWindowName,
    kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID, CGRectMakeWithDictionaryRepresentation,
    CGWindowListCopyWindowInfo, CGWindowListCreate, CGWindowListOption,
};
use objc2_foundation::{NSString, NSURL};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One ordinary window as the window server lists it, front to back.
pub struct Listed {
    pub number: u32,
    pub pid: u32,
    /// The name of the application that owns it.
    pub owner: String,
    /// Empty without the Screen Recording permission.
    pub title: String,
    pub rect: Rect,
    pub onscreen: bool,
}

/// Smaller than this each way is a marker or a shadow, not a window.
const SMALLEST: i32 = 40;

/// The window server's list, in one call that asks no application anything: a
/// hung one is listed like any other.
pub fn listed() -> Vec<Listed> {
    let mut out: Vec<Listed> = described(CGWindowListOption::ExcludeDesktopElements, 0);
    // The full list comes in no particular order; the one on screen is front to
    // back.
    let order = front_to_back();
    out.sort_by_key(|w| order.get(&w.number).copied().unwrap_or(usize::MAX));
    out
}

/// Whether this process has a window on the screen.
pub fn shown() -> bool {
    let options = CGWindowListOption::OptionOnScreenOnly;
    let Some(list) = CGWindowListCopyWindowInfo(options, 0) else {
        return false;
    };
    // SAFETY: the window list is an array of dictionaries keyed by strings.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    // SAFETY: an immutable constant CoreGraphics provides.
    let owner = unsafe { kCGWindowOwnerPID };
    let own = i64::from(std::process::id());
    let found = list.iter().any(|info| {
        info.get(owner)
            .and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64))
            == Some(own)
    });
    found
}

/// One window, without listing the others.
pub fn one(number: u32) -> Option<Listed> {
    described(CGWindowListOption::OptionIncludingWindow, number).pop()
}

fn described(option: CGWindowListOption, window: u32) -> Vec<Listed> {
    let Some(list) = CGWindowListCopyWindowInfo(option, window) else {
        return Vec::new();
    };
    // SAFETY: the window list is an array of dictionaries keyed by strings.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    list.iter().filter_map(|info| parsed(&info)).collect()
}

/// An ordinary window, from its description.
fn parsed(info: &CFDictionary<CFString, CFType>) -> Option<Listed> {
    // SAFETY: immutable constants CoreGraphics provides.
    let keys = unsafe {
        (
            kCGWindowLayer,
            kCGWindowNumber,
            kCGWindowOwnerPID,
            kCGWindowOwnerName,
            kCGWindowName,
            kCGWindowBounds,
            kCGWindowAlpha,
            kCGWindowIsOnscreen,
        )
    };
    let (layer, number, owner, app, name, bounds, alpha, onscreen) = keys;
    let integer = |key| {
        info.get(key)
            .and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64))
    };
    let text = |key| info.get(key).and_then(|v| ax::text(&v)).unwrap_or_default();
    let (Some(0), Some(number), Some(pid)) = (integer(layer), integer(number), integer(owner))
    else {
        return None;
    };
    let clear = info
        .get(alpha)
        .and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_f64))
        .is_some_and(|a| a <= 0.0);
    let mut frame = CGRect::default();
    let dictionary = info
        .get(bounds)
        .and_then(|v| v.downcast::<CFDictionary>().ok())?;
    // SAFETY: a bounds dictionary and a writable rectangle.
    if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(&dictionary), &mut frame) } {
        return None;
    }
    let rect = Rect {
        x: frame.origin.x.round() as i32,
        y: frame.origin.y.round() as i32,
        w: frame.size.width.round() as i32,
        h: frame.size.height.round() as i32,
    };
    let onscreen = info
        .get(onscreen)
        .and_then(|v| v.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
        == Some(true);
    let title = text(name);
    let pid = pid as u32;
    // Off the screen are minimized and hidden windows and those on other
    // spaces, which have titles, and many that were never shown, which
    // have none.
    if clear
        || rect.w < SMALLEST
        || rect.h < SMALLEST
        || (!onscreen && title.is_empty())
        || pid == std::process::id()
    {
        return None;
    }
    Some(Listed {
        number: number as u32,
        pid,
        owner: text(app),
        title,
        rect,
        onscreen,
    })
}

/// Each window on screen, with its place counted from the front.
fn front_to_back() -> HashMap<u32, usize> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCreate(options, 0) else {
        return HashMap::new();
    };
    (0..list.count())
        .map(|i| {
            // SAFETY: an index below the count. This array holds window numbers
            // in place of pointers.
            let number = unsafe { list.value_at_index(i) } as usize as u32;
            (number, i as usize)
        })
        .collect()
}

/// The bundle identifier of a process, empty when it has none. LaunchServices
/// knows it; the application is not asked.
pub fn bundle(pid: u32) -> String {
    running(pid)
        .and_then(|a| a.bundleIdentifier())
        .map(|b| b.to_string())
        .unwrap_or_default()
}

pub fn running(pid: u32) -> Option<objc2::rc::Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid as libc::pid_t)
}

/// Whether this process is the application in use.
pub fn ours() -> bool {
    NSRunningApplication::currentApplication().isActive()
}

pub fn electron(pid: u32) -> bool {
    running(pid)
        .and_then(|a| a.bundleURL())
        .and_then(|u| u.path())
        .is_some_and(|p| {
            Path::new(&p.to_string())
                .join("Contents/Frameworks/Electron Framework.framework")
                .exists()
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

pub fn open(target: &str) -> Result<()> {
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

/// The Dock's process, while it runs.
pub fn dock() -> Option<u32> {
    let identifier = NSString::from_str("com.apple.dock");
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&identifier)
        .firstObject()
        .map(|a| a.processIdentifier() as u32)
}

/// Settings switched on so that an application would build its page tree. The
/// tree goes when they do, so they stay until this is dropped.
pub struct Woken {
    app: Ax,
    switched: Vec<&'static str>,
}

impl Woken {
    /// `None` when there was nothing left to switch on.
    pub fn new(pid: u32) -> Option<Self> {
        let app = Ax::app(pid);
        // Chromium listens to the first, Electron to the second. One that is on
        // already belongs to someone else and is left alone.
        let switched: Vec<&'static str> = ["AXEnhancedUserInterface", "AXManualAccessibility"]
            .into_iter()
            .filter(|name| app.boolean(name) != Some(true))
            .collect();
        // Some Electron releases report an error here and switch on all the
        // same, so the tree, not the status, says whether it worked.
        for name in &switched {
            app.set_boolean(name, true);
        }
        (!switched.is_empty()).then_some(Self { app, switched })
    }
}

impl Drop for Woken {
    fn drop(&mut self) {
        for name in &self.switched {
            self.app.set_boolean(name, false);
        }
    }
}
