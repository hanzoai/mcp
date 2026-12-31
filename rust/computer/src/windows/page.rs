//! A window's page and scroll state, asked afresh of the few elements that know.

use super::tree::{current_string, Marks};
use crate::page::{more, Reload};
use crate::Status;
use ::windows::Win32::UI::Accessibility::{
    IUIAutomationElement, UIA_HelpTextPropertyId, UIA_ScrollVerticalScrollPercentPropertyId,
};
use std::time::Instant;

pub fn status(marks: &Marks, reload: &mut Reload, window: u64) -> Status {
    let mut status = Status::default();
    if let Some((scroll, _)) = &marks.scroll {
        // SAFETY: a live element; the VARIANT frees itself.
        let at = unsafe { scroll.GetCurrentPropertyValue(UIA_ScrollVerticalScrollPercentPropertyId) };
        // Below nothing is how one that does not scroll answers.
        if let Some(at) = at.ok().and_then(|v| f64::try_from(&v).ok()).filter(|at| *at >= 0.0) {
            (status.above, status.below) = more(at, 0.0, 100.0);
        }
    }
    if let Some((button, stop)) = &marks.reload {
        // SAFETY: a live element.
        let shown = unsafe { button.CurrentIsOffscreen() }.is_ok_and(|b| !b.as_bool());
        // SAFETY: as above.
        if let (true, Ok(name)) = (shown, unsafe { button.CurrentName() }) {
            let reads = format!("{name}\n{}", help(button));
            status.loading = *stop || reload.loading(window, &reads, Instant::now());
        }
    }
    status
}

/// A control's tooltip.
pub fn help(element: &IUIAutomationElement) -> String {
    current_string(element, UIA_HelpTextPropertyId).unwrap_or_default()
}
