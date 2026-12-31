//! Reading one window's controls.

use super::ax::{self, Ax};
use super::{common, rules};
use crate::{Element, Rect, Role};
use anyhow::Result;
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType};
use std::rc::Rc;
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_secs(4);
const NODES: usize = 4000;
/// Web pages nest deeply.
const DEPTH: usize = 100;
/// Longest value carried on an element; `text` reads the rest.
const VALUE: usize = 1000;

/// Asked of every element in one message. The value is last, so a terminal,
/// whose text areas hold their whole scrollback, is asked for all but it.
const ATTRIBUTES: [&str; 11] = [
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
    "AXValue",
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
    /// A web area with nothing in it yet was seen.
    pub empty: bool,
    pub marks: Marks,
}

/// The elements that say more of a window than its controls do.
#[derive(Clone, Default)]
pub struct Marks {
    pub pages: Vec<Ax>,
    /// The tallest vertical scroll bar.
    pub bar: Option<(Ax, i32)>,
    /// A browser's reload button, which stops the page while it is fetched.
    pub reload: Option<Ax>,
}

fn names(terminal: bool) -> CFRetained<CFArray<CFString>> {
    let names: Vec<_> = ATTRIBUTES[..ATTRIBUTES.len() - usize::from(terminal)]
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
    pub browser: bool,
}

/// Chrome names the button's class, Safari its identifier.
fn reloads(button: &Ax) -> bool {
    button.string("AXIdentifier").as_deref() == Some("ReloadButton")
        || button
            .attr("AXDOMClassList")
            .ok()
            .and_then(|v| v.downcast::<CFArray>().ok())
            .is_some_and(|list| ax::strings(&list).iter().any(|c| c == "ReloadButton"))
}

/// A list row has no name of its own: the first two texts in it name it.
fn row_name(row: &Ax) -> String {
    let mut texts: Vec<String> = Vec::new();
    let mut pending = std::collections::VecDeque::from([row.clone()]);
    for _ in 0..8 {
        let Some(node) = pending.pop_front() else {
            break;
        };
        if node.string("AXRole").as_deref() == Some("AXStaticText") {
            texts.extend(node.string("AXValue").filter(|t| !t.is_empty()));
        } else {
            pending.extend(node.elements("AXChildren").unwrap_or_default());
        }
        if texts.len() == 2 {
            break;
        }
    }
    texts.join(", ")
}

pub fn walk(root: &Ax, frame: &Frame) -> Result<Walked> {
    let names = names(frame.terminal);
    let deadline = Instant::now() + BUDGET;
    let mut out = Walked::default();
    let mut stack = vec![(root.clone(), 0usize, false, false, Rc::new(Vec::<String>::new()))];
    let mut visited = 0;
    while let Some((node, depth, tabbed, inside, within)) = stack.pop() {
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
        let mut children = at(8).map(ax::elements).unwrap_or_default();
        if axrole == "AXScrollBar" {
            let bar = rect(at(4), at(5));
            if bar.h > bar.w && out.marks.bar.as_ref().is_none_or(|(_, tallest)| bar.h > *tallest) {
                out.marks.bar = Some((node.clone(), bar.h));
            }
        }
        // A page is not searched for it: it can be huge, and could pretend.
        if frame.browser && !inside && axrole == "AXButton" && out.marks.reload.is_none() && reloads(&node) {
            out.marks.reload = Some(node.clone());
        }
        if axrole == "AXWebArea" {
            out.marks.pages.push(node.clone());
            out.page |= !children.is_empty();
            out.empty |= children.is_empty();
        }
        // Of a long list only what shows.
        if matches!(axrole.as_str(), "AXTable" | "AXOutline") {
            if let Ok(rows) = node.elements("AXVisibleRows") {
                if !rows.is_empty() {
                    children = rows;
                }
            }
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
            let held = match frame.terminal {
                true => node.string("AXValue"),
                false => at(10).and_then(|v| ax::text(v)),
            };
            value = held.map(|mut v| {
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
        if name.is_empty() && axrole == "AXRow" {
            name = row_name(&node);
        }
        let on = match role {
            Role::Check | Role::Radio => value.as_deref().and_then(rules::switched),
            _ => None,
        };
        let holds = name.clone();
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
                    on,
                    within: within.to_vec(),
                },
                ax: node.clone(),
            });
        }
        // A closed menu inside a window has nothing on the screen.
        let closed = axrole == "AXMenu" && rect(at(4), at(5)).w <= 0;
        if depth < DEPTH && !closed {
            let tabbed = axrole == "AXTabGroup";
            let inside = inside || axrole == "AXWebArea";
            // The window's own title is not a container's name.
            let within = match string(2).or_else(|| string(3)) {
                Some(label) if depth > 0 => holding(&within, label),
                _ if depth > 0 && axrole == "AXRow" => holding(&within, holds),
                _ => within,
            };
            stack.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|c| (c, depth + 1, tabbed, inside, within.clone())),
            );
        }
    }
    let (mut elements, handles): (Vec<Element>, Vec<Ax>) =
        out.found.into_iter().map(|f| (f.element, f.ax)).unzip();
    common::label_switches(&mut elements);
    out.found = elements
        .into_iter()
        .zip(handles)
        .map(|(element, ax)| Found { element, ax })
        .collect();
    Ok(out)
}

fn holding(within: &Rc<Vec<String>>, name: String) -> Rc<Vec<String>> {
    if name.is_empty() {
        return within.clone();
    }
    let mut out = within.to_vec();
    out.push(name);
    Rc::new(out)
}
