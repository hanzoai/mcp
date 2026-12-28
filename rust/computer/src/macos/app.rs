//! Applications: which own windows, which one is in front, starting one, and
//! asking a browser for its page tree.

use super::ax::{self, Ax};
use super::common::{self, Target};
use anyhow::{anyhow, bail, Result};
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    kCGWindowLayer, kCGWindowOwnerName, kCGWindowOwnerPID, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};
use objc2_foundation::{NSString, NSURL};
use std::path::{Path, PathBuf};

/// An application that owns an ordinary window.
pub struct Owner {
    pub pid: u32,
    pub name: String,
    pub bundle: String,
}

fn entry(
    dictionary: &CFDictionary<CFString, CFType>,
    key: &CFString,
) -> Option<CFRetained<CFType>> {
    dictionary.get(key)
}

/// Owners of ordinary windows, front to back. Read from the window server each
/// time: NSWorkspace's list only updates on a running main loop.
pub fn owners() -> Vec<Owner> {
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

pub fn running(pid: u32) -> Option<objc2::rc::Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid as libc::pid_t)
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

pub fn frontmost() -> Option<u32> {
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
