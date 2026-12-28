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
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest,
    IUIAutomationCondition, IUIAutomationElement, TreeScope_Descendants,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_HasKeyboardFocusPropertyId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId, UIA_IsTextPatternAvailablePropertyId, UIA_NamePropertyId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_ToggleToggleStatePropertyId,
    UIA_ValueValuePropertyId, UIA_PROPERTY_ID,
};
use anyhow::{bail, Context, Result};
use std::hash::{DefaultHasher, Hash, Hasher};

const NODES: i32 = 4000;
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
}

pub struct Reader {
    automation: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    controls: IUIAutomationCondition,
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
                UIA_SelectionItemIsSelectedPropertyId,
                UIA_ToggleToggleStatePropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            let controls = automation.ControlViewCondition()?;
            Ok(Self {
                automation,
                cache,
                controls,
            })
        }
    }

    pub fn walk(&self, window: u64, pid: u32) -> Result<Walked> {
        let handle = system::hwnd(window);
        let host = system::class(handle);
        let failed = || {
            if system::elevated(pid) {
                system::ELEVATED
            } else {
                "the window did not answer UI Automation"
            }
        };
        // SAFETY: COM calls on live interfaces.
        let (all, length) = unsafe {
            let root = self
                .automation
                .ElementFromHandle(handle)
                .with_context(failed)?;
            let all = root
                .FindAllBuildCache(TreeScope_Descendants, &self.controls, &self.cache)
                .with_context(failed)?;
            let length = all.Length()?;
            (all, length)
        };
        let mut out = Walked::default();
        for i in 0..length.min(NODES) {
            // SAFETY: `i` is within the array.
            let uia = unsafe { all.GetElement(i) }?;
            // An element that vanished since the query is left out.
            let Ok(identity) = identity(&uia) else {
                continue;
            };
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
            let has_text = cached(&uia, UIA_IsTextPatternAvailablePropertyId) == Some(1);
            let role = rules::role(control, &class, &host, has_text);
            if role == Role::Other && name.is_empty() {
                continue;
            }
            let selected = cached(&uia, UIA_SelectionItemIsSelectedPropertyId) == Some(1);
            let value = match role {
                _ if secret => None,
                Role::Field | Role::Slider => {
                    current_string(&uia, UIA_ValueValuePropertyId).map(|mut v| {
                        if let Some((end, _)) = v.char_indices().nth(VALUE) {
                            v.truncate(end);
                        }
                        v
                    })
                }
                Role::Check => cached(&uia, UIA_ToggleToggleStatePropertyId).map(|s| s.to_string()),
                Role::Radio | Role::Tab => Some(i32::from(selected).to_string()),
                _ => None,
            };
            let rect = Rect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            };
            let id = common::id(pid, identity);
            if role == Role::Tab {
                out.tabs.push((id, selected));
            }
            out.found.push(Found {
                element: Element {
                    id,
                    role,
                    name,
                    value,
                    rect,
                    window,
                    pid,
                    enabled,
                    focused,
                    showing: !offscreen && rect.w > 0 && rect.h > 0,
                    secret,
                },
                uia,
            });
        }
        Ok(out)
    }
}
