//! A window's controls, kept: read once, and after that only what its
//! application says has changed is read again.

use super::a11y::{holds, Bus, Found, Items, Node};
use super::watch::Change;
use crate::{Element, Rect, Role, Window};
use futures_util::future::join_all;
use std::collections::{HashMap, HashSet};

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

/// Where to click a control for want of an action of its own: its middle, moved
/// by what its application's places are off by. `None` outside its window,
/// where another application would take the click.
pub(super) fn aim(control: Rect, offset: (i32, i32), window: Rect) -> Option<(i32, i32)> {
    let (x, y) = control.center();
    let (x, y) = (x + offset.0, y + offset.1);
    window.holds(x, y).then_some((x, y))
}

impl Snapshot {
    pub async fn read(bus: &Bus, top: Node, window: &Window) -> Self {
        let (id, pid) = (window.id, window.pid);
        let mut me = Self { top: top.clone(), window: id, pid, items: HashMap::new(), offset: (0, 0) };
        let items = bus.items(&top.bus).await;
        me.grow(bus, top, Vec::new(), 0, &items).await;
        if let Some(frame) = me.items.get(&me.top) {
            me.offset = origin(frame.element.rect, window.rect);
        }
        me
    }

    /// Reads `from` and everything on the screen under it.
    async fn grow(&mut self, bus: &Bus, from: Node, within: Vec<String>, depth: usize, items: &Items) {
        let found = bus.walk(from, within, depth, self.window, self.pid, false, items).await;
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
        for node in outermost(&self.items, below) {
            let Some(item) = self.items.get(&node) else { continue };
            let within = item.element.within.clone();
            let depth = match () {
                () if node == self.top => 0,
                () if self.items.get(&self.top).is_some_and(|t| t.children.contains(&node)) => 1,
                () => 2,
            };
            self.forget(&node);
            // All of the window again is asked for in one; a part of it, object by object.
            let items = if node == self.top { bus.items(&node.bus).await } else { Items::new() };
            self.grow(bus, node, within, depth, &items).await;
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

    /// The controls on the screen, in the order they are read: each before what
    /// it holds, and that before what follows it.
    pub fn elements(&self) -> Vec<(&Node, Element)> {
        let (mut out, mut seen) = (Vec::new(), HashSet::new());
        let mut stack = vec![&self.top];
        while let Some(node) = stack.pop() {
            let Some(item) = self.items.get(node).filter(|_| seen.insert(node)) else { continue };
            stack.extend(item.children.iter().rev());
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

    /// Every object held: its AT-SPI role, itself, and what it holds.
    pub fn objects(&self) -> impl Iterator<Item = (&Node, u32, &Element, &[Node])> {
        self.items.iter().map(|(node, i)| (node, i.role, &i.element, i.children.as_slice()))
    }
}

/// Of the parts to read again, those no other one holds: a part is read with
/// what holds it.
fn outermost(items: &HashMap<Node, Item>, parts: Vec<Node>) -> Vec<Node> {
    let children = |n: &Node| items.get(n).into_iter().flat_map(|i| &i.children);
    let mut stack: Vec<&Node> = parts.iter().flat_map(children).collect();
    let mut under = HashSet::new();
    while let Some(n) = stack.pop() {
        if under.insert(n.clone()) {
            stack.extend(children(n));
        }
    }
    parts.into_iter().filter(|p| !under.contains(p)).collect()
}

/// What a text field holds.
async fn value(bus: &Bus, node: &Node, element: &Element) -> Option<String> {
    match element.role {
        Role::Field if !element.secret && element.showing => bus.string(node, 500).await.ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::{self, Cache};
    use super::*;
    use async_io::block_on;

    #[test]
    fn a_click_stays_in_the_controls_window() {
        let window = around().rect;
        let at = |x, y| Rect { x, y, w: 10, h: 10 };
        assert_eq!(aim(at(10, 10), (5, 5), window), Some((20, 20)));
        assert_eq!(aim(at(900, 10), (0, 0), window), None);
        assert_eq!(aim(at(10, 10), (500, 0), window), None);
    }

    fn around() -> Window {
        let rect = Rect { x: 5, y: 5, w: 400, h: 300 };
        Window { id: 1, pid: 2, app: "fake".into(), title: "win".into(), rect, focused: true }
    }

    /// What one read describes.
    fn described(snapshot: &Snapshot) -> Vec<(String, Role, String, Rect, Vec<String>)> {
        let all = snapshot.elements().into_iter();
        all.map(|(n, e)| (n.path.clone(), e.role, e.name, e.rect, e.within)).collect()
    }

    #[test]
    fn one_call_says_what_each_object_is() {
        block_on(async {
            let (_app, bus, log) = fake::app(&fake::window(), Cache::Absent, false).await;
            let each = described(&Snapshot::read(&bus, fake::node("/frame"), &around()).await);
            let paths: Vec<&str> = each.iter().map(|e| e.0.as_str()).collect();
            assert_eq!(paths, ["/frame", "/bar", "/open", "/save"]);
            // Four calls for each of six objects, and where each shown one is.
            assert_eq!(log.all(), 6 * 4 + 4);

            let (_app, bus, log) = fake::app(&fake::window(), Cache::Whole, false).await;
            let listed = described(&Snapshot::read(&bus, fake::node("/frame"), &around()).await);
            assert_eq!(listed, each);
            assert_eq!((log.of("GetItems"), log.of("GetExtents"), log.all()), (1, 4, 5));
        });
    }

    #[test]
    fn what_the_reply_lacks_is_asked_for() {
        block_on(async {
            let (_app, bus, log) = fake::app(&fake::window(), Cache::Without("/save"), false).await;
            let read = described(&Snapshot::read(&bus, fake::node("/frame"), &around()).await);
            assert_eq!(read.len(), 4);
            assert_eq!(read[3].2, "Save");
            // The bar holds more than was listed, and Save was not listed.
            assert_eq!((log.of("GetChildren"), log.of("GetRole"), log.on("GetRole", "/save")), (2, 1, 1));
        });
    }

    #[test]
    fn a_destroyed_object_in_the_reply_is_not_the_whole_listing() {
        block_on(async {
            let mut specs = fake::window();
            specs[4].defunct = true;
            let (_app, bus, log) = fake::app(&specs, Cache::Whole, false).await;
            Snapshot::read(&bus, fake::node("/frame"), &around()).await;
            assert_eq!(log.on("GetChildren", "/bar"), 1);
        });
    }

    #[test]
    fn places_within_a_window_cost_one_call_once_known() {
        block_on(async {
            let mut specs = fake::window();
            (specs[0].at, specs[1].at) = ((0, 0, 400, 300), (0, 0, 400, 40));
            let (_app, bus, log) = fake::app(&specs, Cache::Whole, true).await;
            Snapshot::read(&bus, fake::node("/frame"), &around()).await;
            // Twice until one is somewhere other than the corner, then once.
            assert_eq!(log.of("GetExtents"), 2 + 2 + 2 + 1);
        });
    }

    #[test]
    fn a_part_under_another_is_read_once() {
        block_on(async {
            let (_app, bus, log) = fake::app(&fake::window(), Cache::Whole, false).await;
            let mut snapshot = Snapshot::read(&bus, fake::node("/frame"), &around()).await;
            let before = described(&snapshot);
            log.clear();
            let below = |p: &str| Change { path: p.into(), below: true };
            snapshot.update(&bus, vec![below("/open"), below("/bar")]).await;
            assert_eq!(described(&snapshot), before);
            assert_eq!((log.on("GetRole", "/open"), log.of("GetItems")), (1, 0));
            log.clear();
            snapshot.update(&bus, vec![below("/frame"), below("/bar")]).await;
            assert_eq!(described(&snapshot), before);
            assert_eq!((log.of("GetItems"), log.of("GetRole")), (1, 0));
        });
    }
}
