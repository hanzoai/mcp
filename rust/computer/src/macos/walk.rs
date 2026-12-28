//! Reading one window's controls.

use super::ax::{self, Ax};
use super::{common, rules};
use crate::{Element, Rect, Role};
use anyhow::Result;
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType};
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_secs(4);
const NODES: usize = 4000;
const DEPTH: usize = 60;
/// Longest value carried on an element; `text` reads the rest.
const VALUE: usize = 1000;

const ATTRIBUTES: [&str; 10] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXFocused",
    "AXChildren",
    "AXPlaceholderValue",
];

pub struct Found {
    pub element: Element,
    pub ax: Ax,
}

#[derive(Default)]
pub struct Walked {
    pub found: Vec<Found>,
    /// The window's tab bar as (element id, selected).
    pub tabs: Vec<(u64, bool)>,
    /// A web area with something in it was seen.
    pub page: bool,
}

fn names() -> CFRetained<CFArray<CFString>> {
    let names: Vec<_> = ATTRIBUTES
        .iter()
        .map(|n| CFString::from_static_str(n))
        .collect();
    let refs: Vec<&CFString> = names.iter().map(|n| &**n).collect();
    CFArray::from_objects(&refs)
}

pub fn rect(position: Option<&CFRetained<CFType>>, size: Option<&CFRetained<CFType>>) -> Rect {
    match (
        position.and_then(|p| ax::point(p)),
        size.and_then(|s| ax::size(s)),
    ) {
        (Some(p), Some(s)) => Rect {
            x: p.x.round() as i32,
            y: p.y.round() as i32,
            w: s.width.round() as i32,
            h: s.height.round() as i32,
        },
        _ => Rect::default(),
    }
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.w > 0 && a.h > 0 && a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// The window a walk reads.
pub struct Frame {
    pub id: u64,
    pub pid: u32,
    pub rect: Rect,
    pub terminal: bool,
}

pub fn walk(root: &Ax, frame: &Frame) -> Result<Walked> {
    let names = names();
    let deadline = Instant::now() + BUDGET;
    let mut out = Walked::default();
    let mut stack = vec![(root.clone(), 0usize, false)];
    let mut visited = 0;
    while let Some((node, depth, tabbed)) = stack.pop() {
        if visited >= NODES || Instant::now() >= deadline {
            break;
        }
        visited += 1;
        let values = match node.many(names.as_opaque()) {
            Ok(values) => values,
            // The window itself must answer; a child may vanish mid-walk.
            Err(error) if depth == 0 => return Err(error),
            Err(_) => continue,
        };
        let at = |i: usize| values.get(i).and_then(Option::as_ref);
        let string = |i: usize| at(i).and_then(|v| ax::text(v)).filter(|s| !s.is_empty());
        let axrole = string(0).unwrap_or_default();
        let subrole = string(1).unwrap_or_default();
        let children = at(8).map(ax::elements).unwrap_or_default();
        if axrole == "AXWebArea" && !children.is_empty() {
            out.page = true;
        }
        let role = rules::role(&axrole, &subrole, frame.terminal, tabbed);
        let secret = rules::secret(&subrole);
        let mut value = None;
        if !secret
            && matches!(
                role,
                Role::Field | Role::Check | Role::Radio | Role::Tab | Role::Slider | Role::Text
            )
        {
            value = node.string("AXValue").map(|v| {
                let mut v = v;
                if let Some((end, _)) = v.char_indices().nth(VALUE) {
                    v.truncate(end);
                }
                v
            });
        }
        let mut name = string(2)
            .or_else(|| string(3))
            .or_else(|| string(9))
            .unwrap_or_default();
        if name.is_empty() && role == Role::Text {
            name = value.clone().unwrap_or_default();
        }
        if depth > 0 && (role != Role::Other || !name.is_empty()) {
            let bounds = rect(at(4), at(5));
            let id = common::id(frame.pid, node.identity());
            if tabbed && role == Role::Tab {
                out.tabs.push((id, value.as_deref() == Some("1")));
            }
            out.found.push(Found {
                element: Element {
                    id,
                    role,
                    name,
                    value,
                    rect: bounds,
                    window: frame.id,
                    pid: frame.pid,
                    enabled: at(6).and_then(|v| ax::text(v)).is_none_or(|v| v == "true"),
                    focused: at(7).and_then(|v| ax::text(v)).is_some_and(|v| v == "true"),
                    showing: overlaps(bounds, frame.rect),
                    secret,
                },
                ax: node.clone(),
            });
        }
        if depth < DEPTH {
            let tabbed = axrole == "AXTabGroup";
            stack.extend(children.into_iter().rev().map(|c| (c, depth + 1, tabbed)));
        }
    }
    Ok(out)
}
