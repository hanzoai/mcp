//! A window's page and scroll state, asked afresh of the few elements that know.

use super::ax::Ax;
use super::walk::Marks;
use crate::page::{more, Reload};
use crate::Status;
use objc2_core_foundation::CFNumber;
use std::time::Instant;

/// All a button says it does now.
fn reads(button: &Ax) -> String {
    ["AXHelp", "AXDescription", "AXTitle"]
        .iter()
        .filter_map(|&name| button.string(name))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn status(marks: &Marks, reload: &mut Reload, window: u64) -> Status {
    let mut status = Status::default();
    if let Some((bar, _)) = &marks.bar {
        let at = bar.attr("AXValue").ok();
        if let Some(at) = at.and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_f64)) {
            (status.above, status.below) = more(at, 0.0, 1.0);
        }
    }
    status.loading = marks
        .pages
        .iter()
        .any(|p| p.boolean("AXElementBusy") == Some(true) || p.boolean("AXLoaded") == Some(false));
    if let Some(button) = &marks.reload {
        status.loading |= reload.loading(window, &reads(button), Instant::now());
    }
    status
}

/// A control's tooltip, or a description that is not its name.
pub fn help(element: &Ax, name: &str) -> String {
    element
        .string("AXHelp")
        .filter(|s| !s.is_empty())
        .or_else(|| element.string("AXDescription").filter(|s| s != name))
        .unwrap_or_default()
}
