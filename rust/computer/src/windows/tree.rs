//! Reading one window through UI Automation: one cached query for the whole
//! subtree.

use super::{common, rules, system};
use crate::{Element, Rect, Role};
use ::windows::core::Interface;
use ::windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER, SAFEARRAY};
use ::windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use ::windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    TreeScope_Subtree, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
    UIA_ControlTypePropertyId, UIA_HasKeyboardFocusPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_IsTextPatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId, UIA_NamePropertyId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_ToggleToggleStatePropertyId,
    UIA_ValueValuePropertyId, UIA_PROPERTY_ID, UIA_AutomationIdPropertyId,
    UIA_ScrollVerticallyScrollablePropertyId,
};
use anyhow::{bail, Context, Result};
use std::hash::{DefaultHasher, Hash, Hasher};

const NODES: usize = 4000;
const DEPTH: usize = 100;
/// The control type of a button.
const BUTTON: i32 = 50000;
/// The control type of a document, a web page above all.
const DOCUMENT: i32 = 50030;
/// Longest value carried on an element; `text` reads the rest.
const VALUE: usize = 1000;
/// Longest one message to an application may take, in milliseconds.
const TIMEOUT: u32 = 2000;

pub struct Found {
    pub element: Element,
    pub uia: IUIAutomationElement,
}

#[derive(Default)]
pub struct Walked {
    pub found: Vec<Found>,
    /// The window's tab items as (element id, selected).
    pub tabs: Vec<(u64, bool)>,
    /// A document with something in it was seen.
    pub page: bool,
    /// A document with nothing in it yet was seen.
    pub empty: bool,
    pub marks: Marks,
}

/// The elements that say more of a window than its controls do.
#[derive(Clone, Default)]
pub struct Marks {
    /// The largest element that scrolls up and down, with its area.
    pub scroll: Option<(IUIAutomationElement, i64)>,
    /// A browser's reload button, and whether it is the one that stops.
    pub reload: Option<(IUIAutomationElement, bool)>,
}

pub struct Reader {
    pub automation: IUIAutomation,
    cache: IUIAutomationCacheRequest,
}

struct Array(*mut SAFEARRAY);
impl Drop for Array {
    fn drop(&mut self) {
        // Nothing to do if destroying fails.
        // SAFETY: the array was returned to us to destroy.
        let _ = unsafe { SafeArrayDestroy(self.0) };
    }
}

/// UI Automation's own identity for an element, hashed.
fn identity(element: &IUIAutomationElement) -> Result<u64> {
    // SAFETY: the runtime id is a one-dimensional i32 array we own; its bounds
    // give the length, and access is paired with unaccess.
    unsafe {
        let array = Array(element.GetRuntimeId()?);
        if array.0.is_null() {
            bail!("an element without a runtime id");
        }
        let low = SafeArrayGetLBound(array.0, 1)?;
        let high = SafeArrayGetUBound(array.0, 1)?;
        let length = usize::try_from(high - low + 1).unwrap_or(0);
        let mut data = std::ptr::null_mut();
        SafeArrayAccessData(array.0, &mut data)?;
        let mut hasher = DefaultHasher::new();
        std::slice::from_raw_parts(data.cast::<i32>(), length).hash(&mut hasher);
        SafeArrayUnaccessData(array.0)?;
        Ok(hasher.finish())
    }
}

/// A cached numeric or boolean property; `None` where the element lacks it.
fn cached(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<i32> {
    // SAFETY: the property is in the cache request.
    let value = unsafe { element.GetCachedPropertyValue(property) }.ok()?;
    i32::try_from(&value)
        .ok()
        .or_else(|| bool::try_from(&value).ok().map(i32::from))
}

pub fn current_string(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<String> {
    // SAFETY: a live element; the VARIANT frees itself.
    let value = unsafe { element.GetCurrentPropertyValue(property) }.ok()?;
    ::windows::core::BSTR::try_from(&value)
        .ok()
        .map(|s| s.to_string())
}

impl Reader {
    pub fn new() -> Result<Self> {
        // SAFETY: plain COM creation and configuration; the apartment is alive.
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                    .context("UI Automation is not available")?;
            let timeouts: IUIAutomation2 = automation.cast()?;
            timeouts.SetConnectionTimeout(TIMEOUT)?;
            timeouts.SetTransactionTimeout(TIMEOUT)?;
            let cache = automation.CreateCacheRequest()?;
            for property in [
                UIA_NamePropertyId,
                UIA_ControlTypePropertyId,
                UIA_ClassNamePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_IsTextPatternAvailablePropertyId,
                UIA_IsTogglePatternAvailablePropertyId,
                UIA_SelectionItemIsSelectedPropertyId,
                UIA_ToggleToggleStatePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_ScrollVerticallyScrollablePropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            // One query brings the whole tree, shape and all.
            cache.SetTreeScope(TreeScope_Subtree)?;
            cache.SetTreeFilter(&automation.ControlViewCondition()?)?;
            Ok(Self { automation, cache })
        }
    }

    /// The window's element, its controls cached under it.
    pub fn walk(&self, window: u64, pid: u32) -> Result<(IUIAutomationElement, Walked)> {
        let handle = system::hwnd(window);
        let host = system::class(handle);
        // SAFETY: COM calls on live interfaces.
        let root = unsafe {
            self.automation
                .ElementFromHandleBuildCache(handle, &self.cache)
        }
        .with_context(|| {
            if system::elevated(pid) {
                system::ELEVATED
            } else {
                "the window did not answer UI Automation"
            }
        })?;
        let mut walk = Walk {
            window,
            pid,
            host,
            nodes: 0,
            page: false,
            within: Vec::new(),
            out: Walked::default(),
        };
        walk.children(&root);
        let mut out = walk.out;
        let (mut elements, handles): (Vec<Element>, Vec<IUIAutomationElement>) =
            out.found.into_iter().map(|f| (f.element, f.uia)).unzip();
        common::label_switches(&mut elements);
        out.found = elements
            .into_iter()
            .zip(handles)
            .map(|(element, uia)| Found { element, uia })
            .collect();
        Ok((root, out))
    }
}

struct Walk {
    window: u64,
    pid: u32,
    host: String,
    nodes: usize,
    /// Inside a document.
    page: bool,
    within: Vec<String>,
    out: Walked,
}

impl Walk {
    /// Visit the cached children of an element; false when it has none.
    fn children(&mut self, parent: &IUIAutomationElement) -> bool {
        // SAFETY: the children were cached with the element; none is an error.
        let Ok(children) = (unsafe { parent.GetCachedChildren() }) else {
            return false;
        };
        // SAFETY: reads the length of the array.
        let length = unsafe { children.Length() }.unwrap_or(0);
        for i in 0..length {
            if self.nodes >= NODES {
                break;
            }
            // SAFETY: `i` is within the array.
            if let Ok(child) = unsafe { children.GetElement(i) } {
                self.visit(child);
            }
        }
        length > 0
    }

    fn visit(&mut self, uia: IUIAutomationElement) {
        self.nodes += 1;
        // SAFETY: each of these properties is in the cache request.
        let (name, control, class, r, enabled, focused, offscreen, secret) = unsafe {
            (
                uia.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                uia.CachedControlType().map(|c| c.0).unwrap_or_default(),
                uia.CachedClassName()
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
                uia.CachedBoundingRectangle().unwrap_or_default(),
                uia.CachedIsEnabled().is_ok_and(|b| b.as_bool()),
                uia.CachedHasKeyboardFocus().is_ok_and(|b| b.as_bool()),
                uia.CachedIsOffscreen().is_ok_and(|b| b.as_bool()),
                // Unknown counts as a password: the value is then never read.
                uia.CachedIsPassword().map_or(true, |b| b.as_bool()),
            )
        };
        if cached(&uia, UIA_ScrollVerticallyScrollablePropertyId) == Some(1) {
            let area = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
            if self.out.marks.scroll.as_ref().is_none_or(|(_, largest)| area > *largest) {
                self.out.marks.scroll = Some((uia.clone(), area));
            }
        }
        // Chrome and Edge name the button's class, Firefox its identifier. A
        // page is not searched for it: it could pretend.
        if control == BUTTON && !self.page && self.out.marks.reload.is_none() {
            // SAFETY: the property is in the cache request.
            let id = unsafe { uia.CachedAutomationId() }.map(|s| s.to_string()).unwrap_or_default();
            if class == "ReloadButton" || id == "reload-button" || id == "stop-button" {
                self.out.marks.reload = Some((uia.clone(), id == "stop-button"));
            }
        }
        let has_text = cached(&uia, UIA_IsTextPatternAvailablePropertyId) == Some(1);
        let role = rules::role(control, &class, &self.host, has_text);
        // An element that vanished since the query is left out.
        if role != Role::Other || !name.is_empty() {
            if let Ok(identity) = identity(&uia) {
                let selected = cached(&uia, UIA_SelectionItemIsSelectedPropertyId) == Some(1);
                let toggles = cached(&uia, UIA_IsTogglePatternAvailablePropertyId) == Some(1);
                // 2 is indeterminate: neither on nor off.
                let toggled = toggles
                    .then(|| cached(&uia, UIA_ToggleToggleStatePropertyId))
                    .flatten()
                    .and_then(|s| (s < 2).then_some(s == 1));
                let on = match role {
                    Role::Radio => Some(selected),
                    Role::Check | Role::Button | Role::Item => toggled,
                    _ => None,
                };
                let value = match role {
                    _ if secret => None,
                    Role::Field | Role::Slider => current_string(&uia, UIA_ValueValuePropertyId)
                        .map(|mut v| {
                            if let Some((end, _)) = v.char_indices().nth(VALUE) {
                                v.truncate(end);
                            }
                            v
                        }),
                    Role::Check | Role::Radio | Role::Tab => {
                        let state = if role == Role::Tab {
                            Some(selected)
                        } else {
                            on
                        };
                        state.map(|s| i32::from(s).to_string())
                    }
                    _ => None,
                };
                let rect = Rect {
                    x: r.left,
                    y: r.top,
                    w: r.right - r.left,
                    h: r.bottom - r.top,
                };
                let id = common::id(self.pid, identity);
                if role == Role::Tab {
                    self.out.tabs.push((id, selected));
                }
                self.out.found.push(Found {
                    element: Element {
                        id,
                        role,
                        name: name.clone(),
                        value,
                        rect,
                        window: self.window,
                        pid: self.pid,
                        enabled,
                        focused,
                        showing: !offscreen && rect.w > 0 && rect.h > 0,
                        secret,
                        on,
                        within: self.within.clone(),
                    },
                    uia: uia.clone(),
                });
            }
        }
        if self.within.len() >= DEPTH {
            return;
        }
        let holds = !name.is_empty();
        if holds {
            self.within.push(name);
        }
        let outer = self.page;
        self.page |= control == DOCUMENT;
        let filled = self.children(&uia);
        self.page = outer;
        if holds {
            self.within.pop();
        }
        if control == DOCUMENT {
            self.out.page |= filled;
            self.out.empty |= !filled;
        }
    }
}
