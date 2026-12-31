//! A window's page and scroll state, asked afresh of the few objects that know.

use super::a11y::{
    Bus, Node, ACCESSIBLE, BUSY, BUTTON, DOCUMENTS, SCROLLBAR, TOOLBAR, VALUE,
};
use super::tree::Snapshot;
use crate::page::{more, Reload};
use crate::Status;
use futures_util::future::{join3, join_all};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Firefox's button for stopping a page stands where its reload button was.
const STOP: &str = "stop-button";

#[derive(Default)]
pub(super) struct Pages {
    /// Each window's reload button, once found.
    buttons: HashMap<u64, (Node, bool)>,
    reload: Reload,
}

/// The buttons of the tool bars, pages left out.
fn tools(snapshot: &Snapshot) -> Vec<Node> {
    let held: HashMap<&Node, (u32, bool, &[Node])> =
        snapshot.objects().map(|(n, role, e, c)| (n, (role, e.showing, c))).collect();
    let mut stack: Vec<&Node> =
        held.iter().filter(|(_, v)| v.0 == TOOLBAR).flat_map(|(_, v)| v.2).collect();
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    while let Some(node) = stack.pop() {
        let Some(&(role, showing, children)) = held.get(node).filter(|_| seen.insert(node)) else { continue };
        if role == BUTTON && showing {
            out.push(node.clone());
        }
        if !DOCUMENTS.contains(&role) {
            stack.extend(children);
        }
    }
    out
}

impl Pages {
    pub async fn status(&mut self, bus: &Bus, snapshot: &Snapshot, window: u64) -> Status {
        let mut status = Status::default();
        let pages: Vec<&Node> = snapshot
            .objects()
            .filter(|(_, role, e, _)| DOCUMENTS.contains(role) && e.showing)
            .map(|o| o.0)
            .collect();
        // The tallest vertical bar is the one of the largest scrolling area.
        let bar = snapshot
            .objects()
            .filter(|(_, role, e, _)| *role == SCROLLBAR && e.showing && e.rect.h > e.rect.w)
            .max_by_key(|(_, _, e, _)| e.rect.h)
            .map(|o| o.0);
        if let Some(bar) = bar {
            let read = |name| bus.read::<f64>(bar, VALUE, name);
            if let (Ok(at), Ok(low), Ok(high)) =
                join3(read("CurrentValue"), read("MinimumValue"), read("MaximumValue")).await
            {
                (status.above, status.below) = more(at, low, high);
            }
        }
        // Only a window with a page in it is a browser's.
        if pages.is_empty() {
            return status;
        }
        let states = join_all(pages.iter().map(|p| bus.state(p))).await;
        status.loading = states.into_iter().flatten().any(|s| s.has(BUSY));
        if let Some((name, stop)) = self.button(bus, snapshot, window).await {
            status.loading |= stop || self.reload.loading(window, &name, Instant::now());
        }
        status
    }

    /// What the reload button reads now, and whether it is the one that stops.
    async fn button(&mut self, bus: &Bus, snapshot: &Snapshot, window: u64) -> Option<(String, bool)> {
        let tools = tools(snapshot);
        if !self.buttons.get(&window).is_some_and(|(n, _)| tools.contains(n)) {
            self.buttons.remove(&window);
            for node in tools {
                let attributes: HashMap<String, String> =
                    bus.call(&node, ACCESSIBLE, "GetAttributes", &()).await.unwrap_or_default();
                let is = |name: &str, value: &str| {
                    attributes.get(name).is_some_and(|v| v.split_whitespace().any(|v| v == value))
                };
                let stop = is("id", STOP);
                if stop || is("id", "reload-button") || is("class", "ReloadButton") {
                    self.buttons.insert(window, (node, stop));
                    break;
                }
            }
        }
        let (node, stop) = self.buttons.get(&window)?;
        let name = bus.read::<String>(node, ACCESSIBLE, "Name").await.ok()?;
        let tooltip = bus.read::<String>(node, ACCESSIBLE, "Description").await.unwrap_or_default();
        Some((format!("{name}\n{tooltip}"), *stop))
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::{self, Cache, Spec};
    use super::*;
    use crate::{Rect, Window};
    use async_io::block_on;

    fn browser(busy: bool, tooltip: &'static str, at: f64) -> Vec<Spec> {
        let mut specs = fake::window();
        let like = specs[0];
        let add = |path, role, at, parent| Spec { path, role, name: "", at, parent, ..like };
        specs[3].attribute = ("class", "ReloadButton");
        specs[3].description = tooltip;
        specs.push(Spec { busy, ..add("/page", 95, (5, 50, 380, 250), "/frame") });
        specs.push(Spec { value: Some(at), ..add("/scroll", SCROLLBAR, (390, 50, 10, 250), "/frame") });
        specs
    }

    fn status(specs: Vec<Spec>) -> Status {
        block_on(async {
            let (_app, bus, _log) = fake::app(&specs, Cache::Whole, false).await;
            let rect = Rect { x: 5, y: 5, w: 400, h: 300 };
            let window = Window { id: 1, pid: 2, app: "web".into(), title: "win".into(), rect, focused: true };
            let snapshot = Snapshot::read(&bus, fake::node("/frame"), &window).await;
            Pages::default().status(&bus, &snapshot, 1).await
        })
    }

    #[test]
    fn a_busy_page_or_a_stop_button_is_loading() {
        assert!(!status(browser(false, "Reload this page", 0.0)).loading);
        assert!(status(browser(true, "Reload this page", 0.0)).loading);
        assert!(status(browser(false, "Stop loading this page", 0.0)).loading);
    }

    #[test]
    fn a_scroll_bar_says_where_there_is_more() {
        let top = status(browser(false, "", 0.0));
        assert_eq!((top.above, top.below), (false, true));
        let end = status(browser(false, "", 100.0));
        assert_eq!((end.above, end.below), (true, false));
        assert_eq!(status(fake::window()), Status::default());
    }
}
