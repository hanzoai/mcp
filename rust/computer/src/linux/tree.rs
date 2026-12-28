//! A window's controls, kept: read once, and after that only what its
//! application says has changed is read again.

use super::a11y::{holds, Bus, Found, Node};
use super::watch::Change;
use crate::{Element, Rect, Role, Window};
use futures_util::future::join_all;
use std::collections::{HashMap, HashSet, VecDeque};

struct Item {
    element: Element,
    /// The application says it is on the screen, so what it holds is read.
    shown: bool,
    role: u32,
    children: Vec<Node>,
}

pub(super) struct Snapshot {
    pub top: Node,
    window: u64,
    pid: u32,
    items: HashMap<Node, Item>,
    /// What to add to the application's places to make them the screen's.
    pub offset: (i32, i32),
}

/// Where the application's places start. GTK 4 is never told where its window
/// is, and gives everything as if it were at the corner of the screen.
pub(super) fn origin(frame: Rect, window: Rect) -> (i32, i32) {
    let local = (frame.x, frame.y) == (0, 0) && (frame.w - window.w).abs() <= 80 && (frame.h - window.h).abs() <= 80;
    if local {
        (window.x, window.y)
    } else {
        (0, 0)
    }
}

impl Snapshot {
    pub async fn read(bus: &Bus, top: Node, window: &Window) -> Self {
        let (id, pid) = (window.id, window.pid);
        let mut me = Self { top: top.clone(), window: id, pid, items: HashMap::new(), offset: (0, 0) };
        me.grow(bus, top, Vec::new(), 0).await;
        if let Some(frame) = me.items.get(&me.top) {
            me.offset = origin(frame.element.rect, window.rect);
        }
        me
    }

    /// Reads `from` and everything on the screen under it.
    async fn grow(&mut self, bus: &Bus, from: Node, within: Vec<String>, depth: usize) {
        let found = bus.walk(from, within, depth, self.window, self.pid, false).await;
        let values = join_all(found.iter().map(|f| value(bus, &f.node, &f.element))).await;
        for (Found { node, role, shown, mut element, children }, value) in found.into_iter().zip(values) {
            element.value = value;
            self.items.insert(node, Item { element, shown, role, children });
        }
    }

    fn forget(&mut self, node: &Node) {
        let mut stack = vec![node.clone()];
        while let Some(n) = stack.pop() {
            if let Some(item) = self.items.remove(&n) {
                stack.extend(item.children);
            }
        }
    }

    pub async fn update(&mut self, bus: &Bus, changes: Vec<Change>) {
        let mut wanted: HashMap<Node, bool> = HashMap::new();
        for change in changes {
            let node = Node { bus: self.top.bus.clone(), path: change.path };
            // What is not held is under something that is not on the screen.
            if self.items.contains_key(&node) {
                *wanted.entry(node).or_default() |= change.below;
            }
        }
        let (below, alone): (Vec<_>, Vec<_>) = wanted.into_iter().partition(|w| w.1);
        let mut below: Vec<Node> = below.into_iter().map(|w| w.0).collect();
        let (window, pid) = (self.window, self.pid);
        let read = join_all(alone.into_iter().map(|(node, _)| async move {
            let found = bus.element(&node, window, pid).await.ok();
            let value = match &found {
                Some((_, _, e)) => value(bus, &node, e).await,
                None => None,
            };
            (node, found, value)
        }))
        .await;
        for (node, found, value) in read {
            let Some(item) = self.items.get_mut(&node) else { continue };
            match found {
                // Coming onto the screen, or renaming what holds others,
                // changes what is read under it.
                Some((role, shown, mut element))
                    if shown == item.shown && (element.name == item.element.name || !holds(role)) =>
                {
                    element.within = std::mem::take(&mut item.element.within);
                    element.value = value;
                    (item.element, item.role) = (element, role);
                }
                _ => below.push(node),
            }
        }
        for node in below {
            let Some(item) = self.items.get(&node) else { continue };
            let within = item.element.within.clone();
            let depth = match () {
                () if node == self.top => 0,
                () if self.items.get(&self.top).is_some_and(|t| t.children.contains(&node)) => 1,
                () => 2,
            };
            self.forget(&node);
            self.grow(bus, node, within, depth).await;
        }
    }

    /// The window moved: everything in it moved with it. Done before what
    /// changed is read again.
    pub fn shift(&mut self, from: Rect, to: Rect) {
        if self.offset != (0, 0) {
            self.offset = (to.x, to.y);
            return;
        }
        for item in self.items.values_mut() {
            item.element.rect.x += to.x - from.x;
            item.element.rect.y += to.y - from.y;
        }
    }

    /// The controls on the screen, level by level.
    pub fn elements(&self) -> Vec<(&Node, Element)> {
        let (mut out, mut seen) = (Vec::new(), HashSet::new());
        let mut queue = VecDeque::from([&self.top]);
        while let Some(node) = queue.pop_front() {
            let Some(item) = self.items.get(node).filter(|_| seen.insert(node)) else { continue };
            queue.extend(&item.children);
            let e = &item.element;
            if e.showing && (e.role != Role::Other || !e.name.is_empty()) {
                let mut e = e.clone();
                e.rect.x += self.offset.0;
                e.rect.y += self.offset.1;
                out.push((node, e));
            }
        }
        out
    }
}

/// What a text field holds.
async fn value(bus: &Bus, node: &Node, element: &Element) -> Option<String> {
    match element.role {
        Role::Field if !element.secret && element.showing => bus.string(node, 500).await.ok(),
        _ => None,
    }
}
